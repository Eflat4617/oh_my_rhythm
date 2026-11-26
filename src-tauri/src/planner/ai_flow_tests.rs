//! 계획 세우기 with the AI 도우미 end to end below Tauri (PHASE3-PLAN Z2),
//! with every part of phase 3 the flow touches working together: a goal's
//! note grounds an AI draft from a fake provider on 127.0.0.1 (its evidence
//! names the note's section by heading and number), the draft is approved as
//! the `llm` estimate and scheduled, a focus on its first block is reviewed
//! and learning corrects the task's estimate, an appointment over a later
//! block is found by 다시 맞추기 detection, announced once on this device and
//! approved, the goal is saved as a 틀 that the next similar title proposes,
//! and the profile goes through a backup and a restore onto another profile
//! that opens with the notes and their search index, the spend ledger, the
//! templates, the proposals and the alert latch as they were. Nothing reaches
//! a real provider or the real credential store.
use std::path::Path;
use std::sync::{Arc, Mutex};

use ohmydate_llm::{
    build_note_context, NoteContextRequest, NoteDocument, DEFAULT_NOTE_CONTEXT_LIMITS,
};
use ohmydate_store::spend::SpendState;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::commands::{
    approve_candidate, approve_draft, approve_replan_proposal, complete_session, create_commitment,
    create_note, create_plan, get_availability, get_estimation_profile, get_today, list_blocks,
    list_note_ai_usage, list_notes, list_open_tasks, list_replan_proposals, list_templates,
    put_availability, review_session, save_template, start_session,
};
use super::intake_ai::{answer, start};
use super::model::{
    PlannerAvailabilityPut, PlannerBlock, PlannerBlockQuery, PlannerCommitmentCreate,
    PlannerDraftEvidence, PlannerIntakeAnswer, PlannerIntakeSession, PlannerIntakeStart,
    PlannerNoteAiUsageQuery, PlannerNoteCreate, PlannerNoteQuery, PlannerPlanCreate,
    PlannerReplanQuery, PlannerSessionReview, PlannerSessionStart, PlannerTemplateQuery,
    PlannerTemplateSave,
};
use crate::assistant::tests::{completion, fixture, reply, Provider, KEY};
use crate::assistant::transport::TransportOptions;
use crate::assistant::{commands as assistant_commands, Assistant};
use crate::extensions;
use crate::storage::planner::{PlannerPorts, TestClock};
use crate::storage::Store;

const MINUTE_MS: i64 = 60_000;
/// The Monday the flow runs on, in Seoul.
const MONDAY: &str = "2026-11-16";
/// Due Wednesday 18:00 in Seoul.
const DUE: &str = "2026-11-18T09:00:00.000Z";
const NOTE_BODY: &str = "개요는 마지막에 쓴다.\n\n# 분량\n보고서는 10쪽 PDF로 낸다.";

fn from<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn at(text: &str) -> i64 {
    ohmydate_domain::Instant::parse_rfc3339(text)
        .unwrap()
        .epoch_ms()
}

/// Moves the planner clock to `text`, never backwards.
fn set_clock(clock: &TestClock, now: &mut i64, text: &str) {
    let target = at(text);
    assert!(target >= *now, "{text}");
    clock.advance_ms(target - *now);
    *now = target;
}

fn iso(epoch_ms: i64) -> String {
    ohmydate_domain::Instant::from_epoch_ms(epoch_ms)
        .unwrap()
        .to_rfc3339()
}

/// Every day 09:00–22:00 in Seoul: eight hours a day, an hour of focus at a
/// stretch, then a quarter of an hour off.
fn hours(store: &Store) {
    let rules: Vec<Value> = (1..=7)
        .map(|weekday| json!({ "weekday": weekday, "start_local": "09:00", "end_local": "22:00", "kind": "work" }))
        .collect();
    let put: PlannerAvailabilityPut = from(json!({
        "time_zone": "Asia/Seoul",
        "rules": rules,
        "exceptions": [],
        "prefs": {
            "max_daily_focus_min": 480, "break_after_min": 60, "break_min": 15,
            "day_start_local": "09:00", "day_end_local": "22:00", "risk_level": "p50"
        }
    }));
    let version = get_availability(store).unwrap().version;
    put_availability(store, &put, version).unwrap();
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

/// The section of the note the grounded call sends, as the core builds it:
/// (number, heading, hash) of each.
fn sent_sections(store: &Store, session: &str, note: &str) -> Vec<(usize, Option<String>, String)> {
    store
        .planner_read(|unit| {
            let owner = ohmydate_app::settings::owner(unit)?;
            let stored =
                ohmydate_app::notes::get(unit, &ohmydate_domain::Id::parse(note).unwrap())?;
            let input = ohmydate_app::intake::get_session(
                unit,
                &ohmydate_domain::Id::parse(session).unwrap(),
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
            Ok(context
                .sections
                .into_iter()
                .map(|section| (section.index, section.heading, section.section_hash))
                .collect())
        })
        .unwrap()
}

/// Each question asked gets its answer here, or is skipped.
fn answers(session: &PlannerIntakeSession) -> Vec<PlannerIntakeAnswer> {
    let answers: Vec<Value> = session
        .questions
        .iter()
        .map(|question| match question.field {
            "priority" => json!({ "question_key": "priority", "action": "answer", "value": 2 }),
            field => json!({ "question_key": field, "action": "skip" }),
        })
        .collect();
    from(json!(answers))
}

/// Monday's blocks in Seoul.
fn monday_blocks(store: &Store) -> Vec<PlannerBlock> {
    list_blocks(
        store,
        &from::<PlannerBlockQuery>(json!({
            "from": "2026-11-16T00:00:00+09:00", "to": "2026-11-17T00:00:00+09:00", "limit": 100
        })),
    )
    .unwrap()
    .items
}

/// The rows of `table` in a data file, each as text, in key order.
fn rows(path: &Path, table: &str) -> Vec<String> {
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut statement = connection
        .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY 1"))
        .unwrap();
    let columns = statement.column_count();
    statement
        .query_map([], |row| {
            Ok((0..columns)
                .map(|index| format!("{:?}", row.get_ref(index).unwrap()))
                .collect::<Vec<_>>()
                .join("|"))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn titles(store: &Store, q: &str) -> Vec<String> {
    list_notes(store, &from::<PlannerNoteQuery>(json!({ "q": q })))
        .unwrap()
        .items
        .into_iter()
        .map(|note| note.title)
        .collect()
}

/// Phase 3's tables a backup must carry (with the note search index), and
/// the device's alert click tokens, which a restore clears.
const CARRIED: [&str; 17] = [
    "context_document",
    "context_document_fts_data",
    "context_document_fts_idx",
    "document_link",
    "note_ai_usage",
    "agent_run",
    "agent_proposal",
    "llm_spend",
    "task_template",
    "task_step",
    "estimate",
    "estimation_feedback",
    "work_session",
    "replan_proposal",
    "commitment_event",
    "assistant_settings",
    "planner_replan_alerts",
];

#[tokio::test]
async fn an_ai_plan_runs_through_learning_and_a_detected_replan_and_survives_a_restore() {
    // The DeepSeek address and a model saved, a key and consent: the AI
    // 도우미 is ready. The first provider answers nothing: the draft's
    // evidence must name the note, which only exists below.
    let idle = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(idle.endpoint()));
    fixture.ready().await;
    let clock = fixture.clock.clone();
    let mut now = TestClock::START_MS;
    hours(&fixture.store.lock().unwrap());

    // Monday 08:00 in Seoul: 계획 세우기 with the AI.
    set_clock(&clock, &mut now, "2026-11-15T23:00:00Z");
    let session = start(
        &fixture.assistant,
        &fixture.store,
        &from::<PlannerIntakeStart>(json!({ "input": {
            "title": "운영체제 기말 보고서",
            "deliverable": "10쪽 보고서",
            "due_at": DUE,
            "estimated_scope": "medium",
            "current_progress": 0,
            "availability_confirmed": true
        } })),
    )
    .unwrap();
    assert!(!session.manual);
    assert_eq!((session.state, session.version), ("clarification", 1));

    // A note linked to the goal and allowed to go to the AI: its 분량
    // paragraph is the second section.
    let note = create_note(
        &fixture.store.lock().unwrap(),
        &from::<PlannerNoteCreate>(json!({
            "title": "보고서 안내",
            "body_md": NOTE_BODY,
            "llm_allowed": true,
            "links": [{ "target_kind": "goal", "target_id": session.goal_id }]
        })),
    )
    .unwrap();
    let sections = sent_sections(&fixture.store.lock().unwrap(), &session.id, &note.id);
    let (index, heading, hash) = sections
        .iter()
        .find(|section| section.0 == 1)
        .cloned()
        .unwrap();
    assert_eq!(heading.as_deref(), Some("분량"));

    let output = json!({
        "steps": [
            step("s1", "자료 모으기", "prep", &[], 30, 60),
            step("s2", "본문 쓰기", "work", &["s1"], 120, 240),
            step("s3", "다시 읽기", "review", &["s2"], 30, 60),
        ],
        "assumptions": ["교재 9장을 쓴다"],
        "questionsRemaining": [],
        "evidence": [{ "kind": "fact", "docId": note.id, "sectionHash": hash,
                       "statement": "보고서는 10쪽 PDF", "stepKeys": ["s2"] }],
    });
    let grounded = Provider::start(vec![reply(200, completion(&output))]).await;
    let assistant = Assistant::for_tests(
        fixture.registry.assistant_runs().clone(),
        Some(grounded.endpoint()),
        TransportOptions::default(),
    );
    assistant_commands::save_key(&assistant, &fixture.store, KEY)
        .await
        .unwrap();
    let drafted = answer(
        &assistant,
        &fixture.store,
        &session.id,
        &answers(&session),
        1,
    )
    .await
    .unwrap();
    assert!(idle.seen().is_empty());
    assert_eq!(grounded.seen().len(), 1);
    assert!(
        grounded.seen()[0].body.contains("10쪽 PDF"),
        "the note was sent"
    );
    assert_eq!(
        (drafted.state, drafted.manual, drafted.error),
        ("decomposition", false, None)
    );
    // The evidence says which part of which note: the 분량 paragraph.
    assert_eq!(
        drafted.draft.as_ref().unwrap().evidence,
        Some(vec![PlannerDraftEvidence {
            kind: "fact",
            statement: "보고서는 10쪽 PDF".into(),
            note_id: note.id.clone(),
            section_hash: hash.clone(),
            section_index: Some(u32::try_from(index).unwrap()),
            section_heading: Some("분량".into()),
            step_keys: vec!["s2".into()],
            note_updated_at: note.updated_at.clone(),
        }])
    );
    // The call left a settled charge and the note's AI usage.
    let spends = fixture.spends();
    assert_eq!(spends.len(), 1);
    assert_eq!(spends[0].state, SpendState::Settled);
    let usage = list_note_ai_usage(
        &fixture.store.lock().unwrap(),
        &note.id,
        &PlannerNoteAiUsageQuery::default(),
    )
    .unwrap();
    assert_eq!(usage.items.len(), 1);
    let sent: Vec<String> = sections.iter().map(|section| section.2.clone()).collect();
    assert_eq!(usage.items[0].section_hashes, sent);

    // Approved as the AI's estimate (× 1.3), then scheduled from now to the due.
    let store = fixture.store.lock().unwrap();
    let approval = approve_draft(&store, &session.id, drafted.version).unwrap();
    let goal = approval.session.goal_id.clone();
    let estimates: Vec<(String, &str, u32)> = approval
        .tasks
        .iter()
        .map(|task| {
            let estimate = task.estimate.unwrap().base;
            (task.title.clone(), estimate.method, estimate.p50_minutes)
        })
        .collect();
    assert_eq!(
        estimates,
        [
            ("자료 모으기".to_owned(), "llm", 40),
            ("본문 쓰기".to_owned(), "llm", 160),
            ("다시 읽기".to_owned(), "llm", 40),
        ]
    );
    let plan = create_plan(
        &store,
        &from::<PlannerPlanCreate>(json!({
            "scope": { "goal_id": goal },
            "horizon": { "start": iso(now), "end": DUE }
        })),
    )
    .unwrap();
    let candidate = plan
        .candidates
        .iter()
        .find(|candidate| candidate.policy == "front_loaded")
        .unwrap();
    assert!(candidate.feasible, "{candidate:?}");
    let approved = approve_candidate(
        &store,
        &plan.id,
        &candidate.id,
        None,
        plan.availability_version,
    )
    .unwrap();
    let today = get_today(&store, None).unwrap();
    assert_eq!(today.date, MONDAY);
    let first = today.blocks[0].block.clone();
    let prep = &approval.tasks[0];
    assert_eq!(
        (first.task_id.as_str(), first.start_at.as_str()),
        (prep.id.as_str(), "2026-11-16T00:00:00.000Z")
    );

    // A focus on the prep block that takes twice the estimate, reviewed.
    set_clock(&clock, &mut now, "2026-11-16T00:00:00Z");
    let focus = start_session(
        &store,
        &from::<PlannerSessionStart>(json!({ "task_id": first.task_id, "block_id": first.id })),
    )
    .unwrap();
    set_clock(&clock, &mut now, "2026-11-16T01:20:00Z");
    let focus = complete_session(&store, &focus.id, focus.version).unwrap();
    let feedback = review_session(
        &store,
        &focus.id,
        &from::<PlannerSessionReview>(
            json!({ "outcome": "done", "reason_chips": ["task_larger"] }),
        ),
        focus.version,
    )
    .unwrap();
    assert_eq!(
        (
            feedback.estimated_p50,
            feedback.actual_focus_min,
            feedback.quality
        ),
        (40, 80, "ok")
    );

    // Learning: one sample of the prep kind, and the prep task's estimate
    // corrected upwards from its base; the other kinds keep theirs.
    let profile = get_estimation_profile(&store).unwrap();
    assert_eq!(profile.sample_count, 1);
    let [group] = profile.groups.as_slice() else {
        panic!("{profile:?}");
    };
    assert_eq!((group.key.as_str(), group.sample_count), ("kind:prep", 1));
    let open = list_open_tasks(&store, None).unwrap();
    let current = |id: &str| {
        open.iter()
            .find(|task| task.id == id)
            .unwrap()
            .estimate
            .unwrap()
    };
    let corrected = current(&prep.id);
    assert_eq!(corrected.base.p50_minutes, 40);
    assert!(corrected.current.p50_minutes > 40, "{corrected:?}");
    assert_eq!(corrected.current.method, "personal");
    for task in &approval.tasks[1..] {
        let estimate = current(&task.id);
        assert_eq!(estimate.current, estimate.base, "{}", task.title);
    }

    // An appointment over the next work block still to start.
    let work = approved
        .blocks
        .iter()
        .find(|block| {
            block.task_id == approval.tasks[1].id && at(&block.start_at) > now + 30 * MINUTE_MS
        })
        .unwrap()
        .clone();
    create_commitment(
        &store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "교수님 면담",
            "start_at": work.start_at,
            "end_at": work.end_at,
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();

    // Detection finds nothing while it is off, then the overlap once on.
    assert_eq!(store.planner_detect_replans().unwrap(), None);
    let mut settings = store.proactive_settings().unwrap();
    settings.replan_detection = true;
    store.proactive_save_settings(&settings).unwrap();
    assert!(store.planner_detect_replans().unwrap().is_some());
    let pending = list_replan_proposals(
        &store,
        &from::<PlannerReplanQuery>(json!({ "state": "pending" })),
    )
    .unwrap()
    .items;
    let proposal = pending
        .iter()
        .find(|proposal| proposal.trigger.reason == "commitment_overlap")
        .unwrap_or_else(|| panic!("{pending:?}"))
        .clone();
    assert_eq!(
        (proposal.plan_id.as_str(), proposal.trigger.kind),
        (plan.id.as_str(), "commitment_conflict")
    );
    let overlaps = |block: &PlannerBlock| {
        at(&block.start_at) < at(&work.end_at) && at(&block.end_at) > at(&work.start_at)
    };
    assert!(!proposal
        .candidate
        .blocks
        .iter()
        .any(|block| at(&block.start_at) < at(&work.end_at)
            && at(&block.end_at) > at(&work.start_at)));

    // Announced once on this device: the latch holds it.
    store.set_enabled(extensions::PROACTIVE, true).unwrap();
    settings = store.proactive_settings().unwrap();
    settings.notifications_enabled = true;
    settings.replan_alerts = true;
    store.proactive_save_settings(&settings).unwrap();
    let planner_now = store.planner_now();
    let due = store.planner_due_replan_alerts(planner_now).unwrap();
    assert!(
        due.iter().any(|alert| alert.proposal_id == proposal.id),
        "{due:?}"
    );
    let token = "a".repeat(64);
    let reserved = store
        .planner_replan_alert_reserve(&proposal.id, &token, planner_now)
        .unwrap()
        .unwrap();
    assert_eq!(reserved.proposal_id, proposal.id);
    assert!(store
        .planner_due_replan_alerts(planner_now)
        .unwrap()
        .iter()
        .all(|alert| alert.proposal_id != proposal.id));

    // Approved: the plan's next version, made by 다시 맞추기, keeps the
    // appointment free and the finished prep block done (DECISIONS D35).
    let replanned =
        approve_replan_proposal(&store, &proposal.id, None, proposal.availability_version).unwrap();
    assert_eq!(
        (replanned.plan_id.as_str(), replanned.created_by),
        (plan.id.as_str(), "replan")
    );
    assert!(!replanned.blocks.iter().any(overlaps), "{replanned:?}");
    let monday = monday_blocks(&store);
    let done = monday.iter().find(|block| block.id == first.id).unwrap();
    assert_eq!(done.status, "done");
    assert!(!monday
        .iter()
        .filter(|block| block.status == "planned")
        .any(overlaps));
    let today = get_today(&store, None).unwrap();
    assert_eq!(today.done_count, 1);

    // Saved as a 틀: the next goal with a similar title is asked about it,
    // without a call.
    let template = save_template(
        &store,
        &from::<PlannerTemplateSave>(json!({ "goal_id": goal, "name": "기말 보고서" })),
    )
    .unwrap();
    drop(store);
    let next = start(
        &assistant,
        &fixture.store,
        &from::<PlannerIntakeStart>(json!({ "input": { "title": "자료구조 기말 보고서" } })),
    )
    .unwrap();
    assert_eq!(next.state, "type_detection");
    let detected = next.detected_type.unwrap();
    assert_eq!(
        (detected.classification, detected.template_id.as_deref()),
        ("similar", Some(template.id.as_str()))
    );
    assert_eq!(grounded.seen().len(), 1);

    // A backup of this profile, restored onto another one.
    let store = fixture.store.lock().unwrap();
    let before_today = get_today(&store, None).unwrap();
    let before_profile = get_estimation_profile(&store).unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let snapshot = workspace.path().join("snapshot.sqlite3");
    store.backup_to(&snapshot).unwrap();
    let (schema, documents) = store.backup_summary().unwrap();
    drop(store);
    for table in CARRIED.iter().chain(&["planner_replan_alert_tokens"]) {
        assert!(
            !rows(&snapshot, table).is_empty(),
            "the flow left {table} empty"
        );
    }
    let archive = workspace.path().join("계획.rhythm-backup");
    let resources = workspace.path().join("resources");
    std::fs::create_dir(&resources).unwrap();
    crate::backup::create(
        &archive,
        &snapshot,
        &resources,
        "1794700000".into(),
        schema,
        documents,
    )
    .unwrap();
    let target = workspace.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let (ports, _) = PlannerPorts::pinned("Asia/Seoul");
    drop(Store::open_with_ports(&target.join("rhythm.sqlite3"), ports).unwrap());
    crate::backup::stage_restore_for_tests(&target, &archive).unwrap();
    assert!(crate::backup::recover_pending_restore(&target)
        .unwrap()
        .is_some());

    // The next open: every row as it was, the click token gone.
    let restored = target.join("rhythm.sqlite3");
    for table in CARRIED {
        assert_eq!(rows(&restored, table), rows(&snapshot, table), "{table}");
    }
    assert!(rows(&restored, "planner_replan_alert_tokens").is_empty());
    let (ports, reopened_clock) = PlannerPorts::pinned("Asia/Seoul");
    reopened_clock.advance_ms(now - TestClock::START_MS);
    let reopened = Store::open_with_ports(&restored, ports).unwrap();
    assert!(reopened.enabled(extensions::PLANNER).unwrap());
    assert!(reopened.enabled(extensions::ASSISTANT).unwrap());
    // The note search answers from the restored index: one, two and three
    // characters.
    for q in ["분", "분량", "보고서", "PDF"] {
        assert_eq!(titles(&reopened, q), ["보고서 안내"], "{q}");
    }
    assert!(titles(&reopened, "발표").is_empty());
    assert_eq!(get_today(&reopened, None).unwrap(), before_today);
    let profile = get_estimation_profile(&reopened).unwrap();
    assert_eq!(
        (profile.sample_count, profile.groups.len()),
        (before_profile.sample_count, before_profile.groups.len())
    );
    let templates = list_templates(&reopened, &PlannerTemplateQuery::default()).unwrap();
    assert_eq!(templates.items.len(), 1);
    assert_eq!(templates.items[0].name, "기말 보고서");
    let proposals = list_replan_proposals(&reopened, &from::<PlannerReplanQuery>(json!({})))
        .unwrap()
        .items;
    assert!(proposals
        .iter()
        .any(|item| item.id == proposal.id && item.state == "approved"));
    // The latch is kept, so the proposal is not announced again; the spend
    // counts against today's budget; the AI 도우미's settings came along and
    // the key did not (it is in the device's credential store).
    assert!(reopened
        .planner_due_replan_alerts(reopened.planner_now())
        .unwrap()
        .is_empty());
    let reopened = Arc::new(Mutex::new(reopened));
    let spend = assistant_commands::spend(&reopened).unwrap();
    assert!(spend.day_usd > 0.0, "{spend:?}");
}
