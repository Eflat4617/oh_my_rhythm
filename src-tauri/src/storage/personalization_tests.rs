use super::*;
use crate::archive::model::SourceDefinition;
use crate::storage::personalization::{
    topics, PersonalInterest, PersonalInterestInput, PersonalizationProfile,
};
use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

fn source_definition() -> SourceDefinition {
    SourceDefinition {
        id: "one".into(),
        name: "학사 공지".into(),
        organization: "서강대학교".into(),
        description: "테스트 정보원".into(),
        url: "https://example.edu/".into(),
        family: "main".into(),
        supported: true,
        group: None,
    }
}

fn add_document(
    store: &Store,
    id: i64,
    title: &str,
    category: &str,
    published_at: &str,
    collected_at: &str,
    historical: bool,
) {
    store
        .connection
        .execute(
            "INSERT INTO documents(
                 id,source_id,external_id,canonical_url,title,category,published_at,collected_at,
                 body_html,body_text,content_hash,historical
             ) VALUES(?1,'one',?2,?3,?4,?5,?6,?7,'<p>본문</p>','본문','hash',?8)",
            params![
                id,
                id.to_string(),
                format!("https://example.edu/{id}"),
                title,
                category,
                published_at,
                collected_at,
                historical
            ],
        )
        .unwrap();
    store
        .connection
        .execute(
            "INSERT INTO document_revisions(
                 document_id,canonical_url,title,category,published_at,original,body_html,body_text,content_hash
             ) VALUES(?1,?2,?3,?4,?5,'{}','<p>본문</p>','본문','hash')",
            params![
                id,
                format!("https://example.edu/{id}"),
                title,
                category,
                published_at
            ],
        )
        .unwrap();
    store
        .connection
        .execute("INSERT INTO document_state(document_id) VALUES(?1)", [id])
        .unwrap();
}

fn store() -> (tempfile::TempDir, Store) {
    let (directory, store) = crate::storage::temp_store();
    store
        .catalog_for_extension("test_extension", &[source_definition()])
        .unwrap();
    store.set_enabled("test_extension", true).unwrap();
    for (id, title, category) in [
        (1, "인공지능 연구 공지", "연구"),
        (2, "인공지능 장학 공지", "장학"),
        (3, "다른 행사 소식", "행사"),
    ] {
        add_document(
            &store,
            id,
            title,
            category,
            "2020-01-01",
            "2020-01-01T12:00:00Z",
            true,
        );
    }
    (directory, store)
}

fn date_offset(days_ago: i64) -> String {
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        / 86_400;
    let z = today - days_ago + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = month_part + if month_part < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02}")
}

fn save_interest(store: &Store, name: &str, priority: u8) -> PersonalInterest {
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: name.into(),
            aliases: Vec::new(),
            priority,
            polarity: "positive".into(),
        })
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.name == name)
        .unwrap()
}

fn activity_sequence(store: &Store) -> i64 {
    store
        .connection
        .query_row(
            "SELECT sequence FROM personalization_activity WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn v3_upgrade_preserves_archive_settings_and_models_and_imports_interests() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let legacy_interests = format!(
        "인공지능 · 장학금 · Computer{}Science · Computer   Science · computer science · 분산컴퓨팅 · distributed systems · 시스템프로그래밍 · systems programming · 연구기회 · research · 퀀트금융 · quantitative finance · System{}Programming",
        char::from(9),
        char::from(13)
    );
    {
        let connection = Connection::open(&path).unwrap();
        for migration in [
            include_str!("../../migrations/001_foundation.sql"),
            include_str!("../../migrations/002_archive.sql"),
            include_str!("../../migrations/003_intelligence.sql"),
        ] {
            connection.execute_batch(migration).unwrap();
        }
        connection
            .execute(
                "UPDATE settings SET theme='dark',energy_profile='eco',interests=?1 WHERE id=1",
                [&legacy_interests],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sources(id,name,organization,description,url,family,supported)
             VALUES('old-source','학사','서강','공지','https://example.edu/','main',1)",
                [],
            )
            .unwrap();
        connection.execute(
            "UPDATE sources SET subscribed=1,next_page=7,discovered=42,archived=21 WHERE id='old-source'",
            [],
        ).unwrap();
        connection
            .execute(
                "INSERT INTO extension_preferences VALUES('sogang_notices',1)",
                [],
            )
            .unwrap();
        connection.execute(
            "INSERT INTO documents(source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical)
             VALUES('old-source','1','https://example.edu/1','보존 공지','2020-01-01','','본문','hash',0)",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO document_revisions(document_id,canonical_url,title,published_at,original,body_html,body_text,content_hash)
             VALUES(1,'https://example.edu/1','보존 공지','2020-01-01','원문','','본문','hash')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO resources(document_id,revision_id,url,filename,kind,status,mime,bytes,local_path,sha256)
             VALUES(1,1,'https://example.edu/guide.pdf','guide.pdf','attachment','downloaded','application/pdf',12,'resources/guide.pdf','digest')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO document_state(document_id,is_read,saved,read_at,saved_at) VALUES(1,1,1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO ai_models(id,name,ownership,path,status) VALUES('model','로컬 모델','external','/tmp/model','installed')",
            [],
        ).unwrap();
        connection.execute(
            "UPDATE ai_preferences SET active_model_id='model',setup_completed=1,processing_mode='recent',automatic_limit=5,max_tokens=2048 WHERE id=1",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO ai_jobs(id,document_id,revision_id,task,model_sha256,model_identity_json,prompt_version,schema_version,configuration_hash,status)
             VALUES(1,1,1,'notice_analysis','hash','{}',3,1,'config','completed')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO ai_results(job_id,document_id,revision_id,task,model_sha256,model_identity_json,prompt_version,schema_version,configuration_hash,result_json,partial,processed_chars,total_chars,duration_ms)
             VALUES(1,1,1,'notice_analysis','hash','{}',3,1,'config','{}',0,10,10,1)",
            [],
        ).unwrap();
    }

    let store = Store::open(&path).unwrap();
    assert_eq!(store.settings().unwrap().interests, legacy_interests);
    assert_eq!(store.settings().unwrap().theme, "dark");
    assert_eq!(store.settings().unwrap().energy_profile, "eco");
    assert!(store.enabled("sogang_notices").unwrap());
    assert!(store
        .connection
        .query_row(
            "SELECT subscribed FROM sources WHERE id='old-source'",
            [],
            |row| row.get::<_, bool>(0)
        )
        .unwrap());
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT next_page FROM sources WHERE id='old-source'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        7
    );
    assert!(store.document(1, None).unwrap().item.is_read);
    assert!(store.document(1, None).unwrap().item.saved);
    assert_eq!(store.connection.query_row("SELECT COUNT(*) FROM resources WHERE status='downloaded' AND local_path='resources/guide.pdf'", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    // Analysis results were retired with summaries (migration 033); the
    // model row stays until the user removes it.
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM ai_models WHERE id='model'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    let snapshot = store.personalization_snapshot().unwrap();
    assert_eq!(snapshot.interests.len(), 7, "{:#?}", snapshot.interests);
    let ai = snapshot
        .interests
        .iter()
        .find(|interest| interest.name == "인공지능")
        .unwrap();
    assert!(ai.aliases.iter().any(|alias| alias == "AI"));
    assert_eq!(ai.polarity, "positive");
    let computer = snapshot
        .interests
        .iter()
        .find(|interest| interest.name == "Computer Science")
        .unwrap();
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT normalized FROM personalization_interests WHERE id=?1",
                [computer.id],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "computer science"
    );
    let distributed = snapshot
        .interests
        .iter()
        .find(|interest| interest.name == "분산컴퓨팅")
        .unwrap();
    assert!(distributed
        .aliases
        .iter()
        .any(|alias| alias == "distributed systems"));
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT normalized FROM personalization_interests WHERE id=?1",
                [distributed.id],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "distributed systems"
    );
    for (name, alias) in [
        ("시스템프로그래밍", "systems programming"),
        ("연구기회", "research opportunity"),
        ("퀀트금융", "quantitative finance"),
    ] {
        let interest = snapshot
            .interests
            .iter()
            .find(|interest| interest.name == name)
            .unwrap();
        assert!(interest.aliases.iter().any(|stored| stored == alias));
    }
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "computer science".into(),
            aliases: vec![],
            priority: 3,
            polarity: "positive".into(),
        })
        .unwrap();
    let after_edit = store.personalization_snapshot().unwrap();
    assert_eq!(after_edit.interests.len(), 7);
    assert!(store.document(1, None).unwrap().item.saved);
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT extension_id FROM source_extensions WHERE source_id='old-source'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "sogang_notices"
    );
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);

    store.personalization_reset().unwrap();
    assert_eq!(store.settings().unwrap().interests, "");
    assert!(store.document(1, None).unwrap().item.saved);
}

#[test]
fn korean_english_aliases_merge_as_one_explicit_interest() {
    let (_directory, store) = store();
    let first = store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "AI".into(),
            aliases: vec![],
            priority: 5,
            polarity: "positive".into(),
        })
        .unwrap();
    assert!(first.interests[0]
        .aliases
        .iter()
        .any(|alias| alias == "인공지능"));
    let second = store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "인공지능".into(),
            aliases: vec![],
            priority: 2,
            polarity: "positive".into(),
        })
        .unwrap();
    assert_eq!(second.interests.len(), 1);
    assert_eq!(second.interests[0].id, first.interests[0].id);
    assert_eq!(second.interests[0].priority, 2);
}

#[test]
fn profile_interests_feedback_and_learning_preference_persist_after_reopen() {
    let (directory, store) = store();
    let path = directory.path().join("rhythm.sqlite3");
    store
        .personalization_save_profile(&PersonalizationProfile {
            university: "서강대학교".into(),
            department: "컴퓨터공학과".into(),
            study_level: "학부 3학년".into(),
        })
        .unwrap();
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "분산 시스템".into(),
            aliases: vec!["distributed systems".into()],
            priority: 4,
            polarity: "positive".into(),
        })
        .unwrap();
    store.personalization_set_learning(false).unwrap();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    drop(store);

    let reopened = Store::open(&path).unwrap();
    let snapshot = reopened.personalization_snapshot().unwrap();
    assert_eq!(snapshot.profile.department, "컴퓨터공학과");
    assert_eq!(snapshot.profile.study_level, "학부 3학년");
    assert!(!snapshot.learning_enabled);
    let interest = snapshot
        .interests
        .iter()
        .find(|interest| interest.name == "분산 시스템")
        .unwrap();
    assert_eq!(interest.priority, 4);
    assert!(interest
        .aliases
        .iter()
        .any(|alias| alias == "distributed systems"));
    assert_eq!(
        reopened.personalization_feedback(1).unwrap().as_deref(),
        Some("interested")
    );
}

#[test]
fn behavioral_topic_extraction_excludes_known_sensitive_terms() {
    let korean = topics("장애학생 보조공학 지원", None);
    assert!(korean.iter().all(|topic| !topic.contains("장애")));

    let english = topics("women's disability scholarship", None);
    assert!(english
        .iter()
        .all(|topic| !topic.contains("women") && !topic.contains("disability")));
    assert!(english.contains("scholarship"));
}
#[test]
fn learning_requires_distinct_documents_and_feedback_updates_are_idempotent() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    let sequence = activity_sequence(&store);
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    assert_eq!(activity_sequence(&store), sequence);
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));

    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    let learned = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned" && interest.name == "인공지능")
        .unwrap();
    assert_eq!(learned.evidence_count, 2);
    assert!(learned
        .evidence_summary
        .as_deref()
        .unwrap()
        .contains("서로 다른 2개 공지에서 저장하거나 관심 표시한 행동을 근거로 제안"));

    store
        .personalization_set_feedback(1, Some("not_interested"))
        .unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
    assert_eq!(
        store.personalization_feedback(2).unwrap().as_deref(),
        Some("interested")
    );
    store
        .personalization_set_feedback(3, Some("not_interested"))
        .unwrap();
    assert_eq!(
        store.personalization_feedback(3).unwrap().as_deref(),
        Some("not_interested")
    );
    store.personalization_set_feedback(3, None).unwrap();
    assert_eq!(store.personalization_feedback(3).unwrap(), None);
}
#[test]
fn negative_document_feedback_does_not_withdraw_independent_saved_evidence() {
    let (_directory, store) = store();
    store.set_document_state(1, None, Some(true)).unwrap();
    store.set_document_state(2, None, Some(true)).unwrap();
    assert!(store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));

    store
        .personalization_set_feedback(1, Some("not_interested"))
        .unwrap();
    let learned = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned" && interest.name == "인공지능")
        .unwrap();
    assert_eq!(learned.evidence_count, 2);
    assert_eq!(
        store.personalization_feedback(1).unwrap().as_deref(),
        Some("not_interested")
    );

    store.set_document_state(1, None, Some(false)).unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
}

#[test]
fn learned_memory_expires_after_retention_window() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    assert!(store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));

    store.connection.execute(
        "UPDATE personalization_evidence SET created_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-181 days')",
        [],
    ).unwrap();
    let cached = store.personalization_snapshot().unwrap();
    assert!(cached
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));
    assert!(
        store
            .connection
            .query_row("SELECT COUNT(*) FROM personalization_evidence", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
            > 0
    );
    store
        .connection
        .execute(
            "UPDATE personalization_activity SET last_recomputed_at='2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    let snapshot = store.personalization_snapshot().unwrap();
    assert!(!snapshot
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));
    assert_eq!(
        store
            .connection
            .query_row("SELECT COUNT(*) FROM personalization_evidence", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        0
    );
}

#[test]
fn learning_disabled_does_not_backfill_unchanged_feedback_or_saves() {
    let (_directory, store) = store();
    store.personalization_set_learning(false).unwrap();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    store.set_document_state(1, None, Some(true)).unwrap();
    store.set_document_state(2, None, Some(true)).unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));

    store.personalization_set_learning(true).unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    store.set_document_state(2, None, Some(true)).unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));

    store.personalization_set_feedback(1, None).unwrap();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));
    store.personalization_set_feedback(2, None).unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    assert!(store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
}

#[test]
fn save_learning_is_idempotent_and_unsave_retracts_its_evidence() {
    let (_directory, store) = store();
    store.set_document_state(1, None, Some(true)).unwrap();
    let sequence = activity_sequence(&store);
    store.set_document_state(1, None, Some(true)).unwrap();
    assert_eq!(activity_sequence(&store), sequence);
    store.set_document_state(2, None, Some(true)).unwrap();
    assert!(store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));

    store.personalization_set_learning(false).unwrap();
    store.set_document_state(1, None, Some(true)).unwrap();
    assert!(store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
    store.set_document_state(1, None, Some(false)).unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
    store.set_document_state(2, None, Some(false)).unwrap();
}
#[test]
fn reading_documents_does_not_create_behavioral_memory() {
    let (_directory, store) = store();
    store.set_document_state(1, Some(true), None).unwrap();
    store.set_document_state(2, Some(true), None).unwrap();
    assert_eq!(activity_sequence(&store), 0);
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));
}

#[test]
fn profile_and_interests_change_ranking_with_grounded_reasons() {
    let (_directory, store) = store();
    store
        .connection
        .execute("UPDATE documents SET title='장학 공지' WHERE id=2", [])
        .unwrap();
    save_interest(&store, "장학", 5);
    let scholarship = store.personalization_recommendations(3).unwrap();
    assert_eq!(scholarship.items[0].item.id, 2);
    assert!(scholarship.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘장학’")));

    store.personalization_reset().unwrap();
    save_interest(&store, "AI", 5);
    let artificial_intelligence = store.personalization_recommendations(3).unwrap();
    assert_eq!(artificial_intelligence.items[0].item.id, 1);
    assert!(artificial_intelligence.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘AI’")));
    assert!(artificial_intelligence.items[0]
        .item
        .title
        .contains("인공지능"));
}

#[test]
fn ranking_uses_full_indexed_body_beyond_the_display_snippet() {
    let (_directory, store) = store();
    let body = format!("{}분산 시스템 연구 기회", "무관한 본문 내용 ".repeat(60));
    assert!(body.find("분산 시스템").unwrap() > 320);
    store
        .connection
        .execute(
            "UPDATE documents SET title='일반 소식',category='일반',body_text=?1 WHERE id=1",
            [&body],
        )
        .unwrap();
    save_interest(&store, "분산 시스템", 5);

    let recommendations = store.personalization_recommendations(3).unwrap();
    assert_eq!(recommendations.items[0].item.id, 1);
    // The board id follows the candidate columns and precedes the term matches.
    assert_eq!(recommendations.items[0].item.external_id, "1");
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘분산 시스템’")));
    assert!(!recommendations.items[0]
        .item
        .snippet
        .contains("분산 시스템"));
}

#[test]
fn short_interest_terms_retrieve_old_documents_outside_recent_candidates() {
    let (_directory, store) = store();
    add_document(
        &store,
        4,
        "ML systems research opportunity",
        "Research",
        "2000-01-01",
        "2000-01-01T12:00:00Z",
        true,
    );
    for id in 10..520 {
        add_document(
            &store,
            id,
            &format!("Unrelated historical notice {id}"),
            "General",
            "2000-01-01",
            "2000-01-01T12:00:00Z",
            true,
        );
    }
    save_interest(&store, "ML", 5);

    let recommendations = store.personalization_recommendations(8).unwrap();
    let match_item = recommendations
        .items
        .iter()
        .find(|recommendation| recommendation.item.id == 4)
        .unwrap();
    assert!(match_item
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘ML’")));
}
#[test]
fn explicit_lower_interest_topics_reduce_relevance_and_can_be_corrected() {
    let (_directory, store) = store();
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "장학".into(),
            aliases: vec![],
            priority: 5,
            polarity: "negative".into(),
        })
        .unwrap();
    let lower_interest = store.personalization_recommendations(3).unwrap();
    assert_eq!(lower_interest.items.len(), 3);
    assert_eq!(lower_interest.items.last().unwrap().item.id, 2);
    assert!(lower_interest
        .items
        .last()
        .unwrap()
        .reasons
        .iter()
        .any(|reason| reason.contains("덜 보고 싶은 분야 ‘장학’")));

    save_interest(&store, "장학", 5);
    assert_eq!(
        store.personalization_recommendations(3).unwrap().items[0]
            .item
            .id,
        2
    );
}
#[test]
fn korean_english_interest_aliases_match_notice_terms() {
    let (_directory, store) = store();
    store.connection.execute(
        "UPDATE documents SET title='Scholarship for undergraduate study',category='Student funding' WHERE id=3",
        [],
    ).unwrap();
    let interest = save_interest(&store, "장학", 5);
    assert!(interest.aliases.iter().any(|alias| alias == "scholarship"));
    let recommendations = store.personalization_recommendations(3).unwrap();
    let english_notice = recommendations
        .items
        .iter()
        .find(|item| item.item.id == 3)
        .unwrap();
    assert!(english_notice
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘장학’")));

    store.personalization_reset().unwrap();
    store.connection.execute(
        "UPDATE documents SET title='Distributed systems internships',category='Computing' WHERE id=3",
        [],
    ).unwrap();
    let distributed = save_interest(&store, "분산 시스템", 5);
    assert!(distributed
        .aliases
        .iter()
        .any(|alias| alias == "distributed systems"));
    let recommendations = store.personalization_recommendations(3).unwrap();
    let english_notice = recommendations
        .items
        .iter()
        .find(|item| item.item.id == 3)
        .unwrap();
    assert!(english_notice
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘분산 시스템’")));
}
#[test]
fn explicit_priority_outranks_a_weak_learned_interest() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    save_interest(&store, "장학", 1);
    let recommendations = store.personalization_recommendations(3).unwrap();
    assert_eq!(recommendations.items[0].item.id, 2);
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("장학")));
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("인공지능")));
}

#[test]
fn negative_feedback_is_document_scoped_and_beats_positive_relevance() {
    let (_directory, store) = store();
    save_interest(&store, "장학", 5);
    store
        .personalization_set_feedback(2, Some("not_interested"))
        .unwrap();
    let recommendations = store.personalization_recommendations(3).unwrap();
    assert_eq!(recommendations.items.last().unwrap().item.id, 2);
    assert!(recommendations
        .items
        .last()
        .unwrap()
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 없음")));
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));
}
#[test]
fn subscribed_source_is_a_small_explainable_preference() {
    let (_directory, store) = store();
    store
        .catalog_for_extension(
            "test_extension",
            &[
                source_definition(),
                SourceDefinition {
                    id: "two".into(),
                    name: "다른 정보원".into(),
                    organization: "연구소".into(),
                    description: "두 번째 정보원".into(),
                    url: "https://research.example.edu/".into(),
                    family: "research".into(),
                    supported: true,
                    group: None,
                },
            ],
        )
        .unwrap();
    store
        .connection
        .execute("UPDATE documents SET source_id='two' WHERE id=3", [])
        .unwrap();
    store.subscribe("one", true).unwrap();

    let recommendations = store.personalization_recommendations(3).unwrap();
    assert_eq!(recommendations.items[0].item.source_id, "one");
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason == "구독 중인 정보원"));
    save_interest(&store, "연구소", 5);
    let organization_match = store.personalization_recommendations(3).unwrap();
    assert_eq!(organization_match.items[0].item.source_id, "two");
    assert!(organization_match.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘연구소’")));
}

#[test]
fn publication_freshness_collection_recency_and_backfill_are_distinct() {
    let (_directory, store) = store();
    let today = date_offset(0);
    let old = date_offset(60);
    store
        .connection
        .execute(
            "UPDATE documents SET published_at=?1,collected_at=?2,historical=0 WHERE id=1",
            params![today, format!("{today}T12:00:00Z")],
        )
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET published_at=?1,collected_at=?2,historical=1 WHERE id=2",
            params![today, format!("{today}T12:00:00Z")],
        )
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET last_revision_at=?1 WHERE id=2",
            [format!("{today}T12:00:00Z")],
        )
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET published_at=?1,collected_at=?2,historical=0 WHERE id=3",
            params![old, format!("{today}T12:00:00Z")],
        )
        .unwrap();
    save_interest(&store, "distributed systems", 1);

    let recommendations = store.personalization_recommendations(3).unwrap();
    assert_eq!(
        recommendations
            .items
            .iter()
            .map(|item| item.item.id)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason == "최근 게시"));
    assert!(recommendations.items[1]
        .reasons
        .iter()
        .any(|reason| reason == "최근 내용이 갱신된 공지"));
    assert!(recommendations.items[2]
        .reasons
        .iter()
        .any(|reason| reason == "최근 보관된 오래된 공지"));
}
#[test]
fn recently_updated_historical_documents_are_bounded_candidates() {
    let (_directory, store) = store();
    let today = date_offset(0);
    store.connection.execute(
        "UPDATE documents SET published_at='2020-01-01',collected_at='2020-01-01T00:00:00Z',historical=1 WHERE id<=3",
        [],
    ).unwrap();
    for id in 4..=650 {
        add_document(
            &store,
            id,
            "Historical notice",
            "학사",
            "2020-01-01",
            "2020-01-01T00:00:00Z",
            true,
        );
    }
    store
        .connection
        .execute(
            "UPDATE documents SET title='Updated historical notice',last_revision_at=?1 WHERE id=1",
            [format!("{today}T12:00:00Z")],
        )
        .unwrap();
    save_interest(&store, "quantitative finance", 1);

    let recommendations = store.personalization_recommendations(1).unwrap();
    assert_eq!(recommendations.items[0].item.id, 1);
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason == "최근 내용이 갱신된 공지"));
}

#[test]
fn malformed_publication_dates_do_not_receive_freshness_reasons() {
    let (_directory, store) = store();
    store.connection.execute("UPDATE documents SET published_at='2026-02-31',collected_at='2020-01-01T00:00:00Z',historical=0 WHERE id=1", []).unwrap();
    save_interest(&store, "systems", 1);
    let item = store
        .personalization_recommendations(3)
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.item.id == 1)
        .unwrap();
    assert!(!item.reasons.iter().any(|reason| reason.contains("최근")));
}
#[test]
fn old_behavioral_evidence_and_document_feedback_no_longer_dominate_ranking() {
    let (_directory, store) = store();
    save_interest(&store, "AI", 1);
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    assert_eq!(
        store.personalization_recommendations(3).unwrap().items[0]
            .item
            .id,
        1
    );
    store.connection.execute(
        "UPDATE personalization_evidence SET created_at='2000-01-01T00:00:00Z' WHERE document_id=1",
        [],
    ).unwrap();
    store.connection.execute(
        "UPDATE personalization_feedback SET updated_at='2000-01-01T00:00:00Z' WHERE document_id=1",
        [],
    ).unwrap();

    store
        .connection
        .execute(
            "UPDATE personalization_activity SET last_recomputed_at='2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    let snapshot = store.personalization_snapshot().unwrap();
    assert!(!snapshot
        .interests
        .iter()
        .any(|interest| interest.origin == "learned"));
    assert_eq!(
        store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM personalization_evidence WHERE document_id=1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );
    let recommendations = store.personalization_recommendations(3).unwrap();
    assert_eq!(recommendations.items[0].item.id, 2);
    assert!(!recommendations
        .items
        .iter()
        .find(|item| item.item.id == 1)
        .unwrap()
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 표시한 공지")));
}

#[test]
fn disabled_extension_items_leave_recommendations_but_remain_in_archive() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store.set_enabled("test_extension", false).unwrap();
    assert!(store
        .personalization_recommendations(10)
        .unwrap()
        .items
        .is_empty());
    assert_eq!(
        store.personalization_feedback(1).unwrap().as_deref(),
        Some("interested")
    );
    assert_eq!(
        store
            .archive_query(&crate::archive::model::ArchiveQuery::default())
            .unwrap()
            .items
            .len(),
        3
    );

    store.set_enabled("test_extension", true).unwrap();
    assert!(!store
        .personalization_recommendations(10)
        .unwrap()
        .items
        .is_empty());
}
#[test]
fn missing_extension_preference_is_disabled_for_recommendations_only() {
    let (_directory, store) = store();
    store
        .connection
        .execute(
            "DELETE FROM extension_preferences WHERE extension_id='test_extension'",
            [],
        )
        .unwrap();
    assert!(store
        .personalization_recommendations(10)
        .unwrap()
        .items
        .is_empty());
    assert_eq!(
        store
            .archive_query(&crate::archive::model::ArchiveQuery::default())
            .unwrap()
            .items
            .len(),
        3
    );
}

#[test]
fn cold_start_is_useful_unpersonalized_and_deterministic() {
    let (_directory, store) = store();
    let first = store.personalization_recommendations(2).unwrap();
    let second = store.personalization_recommendations(2).unwrap();
    assert!(!first.has_preferences);
    assert_eq!(first.items.len(), 2);
    assert!(first.items.iter().all(|item| item.reasons.is_empty()));
    assert_eq!(
        first
            .items
            .iter()
            .map(|item| item.item.id)
            .collect::<Vec<_>>(),
        second
            .items
            .iter()
            .map(|item| item.item.id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn deleting_memory_suppresses_unchanged_evidence_until_new_activity() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    let learned = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned" && interest.name == "인공지능")
        .unwrap();
    store.personalization_remove_interest(learned.id).unwrap();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));

    store.personalization_set_feedback(1, None).unwrap();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    assert!(store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
}
#[test]
fn renaming_a_learned_memory_suppresses_its_old_topic_from_unchanged_evidence() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    let learned = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned" && interest.name == "인공지능")
        .unwrap();

    store
        .personalization_save_interest(&PersonalInterestInput {
            id: Some(learned.id),
            name: "시스템 프로그래밍".into(),
            aliases: vec!["AI".into()],
            priority: 3,
            polarity: "positive".into(),
        })
        .unwrap();
    store
        .personalization_set_feedback(3, Some("not_interested"))
        .unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
    let published = date_offset(1);
    let collected = format!("{published}T12:00:00Z");
    add_document(
        &store,
        4,
        "인공지능 연구 기회 새 공지",
        "연구",
        &published,
        &collected,
        false,
    );
    store
        .personalization_set_feedback(4, Some("interested"))
        .unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
}

#[test]
fn deleting_an_explicit_interest_also_suppresses_retained_behavioral_evidence() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    let explicit = store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "인공지능".into(),
            aliases: vec![],
            priority: 3,
            polarity: "positive".into(),
        })
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.name == "인공지능")
        .unwrap();
    store.personalization_remove_interest(explicit.id).unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
}

#[test]
fn deleting_explicit_interest_suppresses_unchanged_evidence_for_its_aliases() {
    let (_directory, store) = store();
    let explicit = store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "Machine Learning".into(),
            aliases: vec!["AI".into()],
            priority: 3,
            polarity: "positive".into(),
        })
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.name == "Machine Learning")
        .unwrap();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));

    store.personalization_remove_interest(explicit.id).unwrap();
    assert!(!store
        .personalization_snapshot()
        .unwrap()
        .interests
        .iter()
        .any(|interest| interest.origin == "learned" && interest.name == "인공지능"));
}

#[test]
fn learned_interest_id_remains_stable_when_evidence_count_changes() {
    let (_directory, store) = store();
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    store
        .personalization_set_feedback(2, Some("interested"))
        .unwrap();
    let before = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned" && interest.name == "인공지능")
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET title='인공지능 시스템 공지' WHERE id=3",
            [],
        )
        .unwrap();
    store
        .personalization_set_feedback(3, Some("interested"))
        .unwrap();
    let after = store
        .personalization_snapshot()
        .unwrap()
        .interests
        .into_iter()
        .find(|interest| interest.origin == "learned" && interest.name == "인공지능")
        .unwrap();
    assert_eq!(before.id, after.id);
    assert_eq!(after.evidence_count, 3);
}

#[test]
fn source_diversity_is_bounded_and_explained_when_it_changes_selection() {
    let (_directory, store) = store();
    store
        .catalog_for_extension(
            "test_extension",
            &[
                source_definition(),
                SourceDefinition {
                    id: "two".into(),
                    name: "연구 공지".into(),
                    organization: "연구소".into(),
                    description: "두 번째 정보원".into(),
                    url: "https://research.example.edu/".into(),
                    family: "research".into(),
                    supported: true,
                    group: None,
                },
            ],
        )
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET source_id='two',title='일반 연구 안내' WHERE id=3",
            [],
        )
        .unwrap();
    for id in [4, 5] {
        add_document(
            &store,
            id,
            "AI systems research",
            "research",
            "2020-01-01",
            "2020-01-01T12:00:00Z",
            true,
        );
    }
    save_interest(&store, "인공지능", 5);
    let recommendations = store.personalization_recommendations(4).unwrap();
    assert!(
        recommendations
            .items
            .iter()
            .filter(|item| item.item.source_id == "one")
            .count()
            <= 3
    );
    assert!(recommendations
        .items
        .iter()
        .any(|item| item.item.source_id == "two"
            && item
                .reasons
                .iter()
                .any(|reason| reason.contains("출처 편중"))));
}

#[test]
fn ranking_candidate_retrieval_is_bounded_and_uses_local_fts_for_older_matches() {
    let (_directory, store) = store();
    store
        .connection
        .execute(
            "UPDATE documents SET title='RareSystemsTopic' WHERE id=1",
            [],
        )
        .unwrap();
    let tx = store.connection.unchecked_transaction().unwrap();
    for id in 4..2004 {
        tx.execute(
            "INSERT INTO documents(id,source_id,external_id,canonical_url,title,published_at,collected_at,body_html,body_text,content_hash,historical)
             VALUES(?1,'one',?2,?3,'일반 공지','2020-01-01','2020-01-01T00:00:00Z','본문','본문','hash',1)",
            params![id, id.to_string(), format!("https://example.edu/{id}")],
        ).unwrap();
    }
    tx.commit().unwrap();
    for index in 0..32 {
        let topic = if index == 0 {
            "RareSystemsTopic".to_string()
        } else {
            format!("otherSystemsTopic{index}")
        };
        save_interest(&store, &topic, 5);
    }
    let start = std::time::Instant::now();
    let result = store.personalization_recommendations(10).unwrap();
    eprintln!(
        "bounded personalization ranking for 2,003 documents: {:?}",
        start.elapsed()
    );
    assert_eq!(result.items.len(), 10);
    assert!(result.items.iter().any(|item| item.item.id == 1));
}
#[test]
fn short_korean_interest_finds_old_category_matches_outside_recent_candidates() {
    let (_directory, store) = store();
    store
        .connection
        .execute(
            "UPDATE documents SET title='Older funding notice',category='장학' WHERE id=1",
            [],
        )
        .unwrap();
    store
        .connection
        .execute(
            "UPDATE documents SET title='Different event',category='행사' WHERE id=2",
            [],
        )
        .unwrap();
    let tx = store.connection.unchecked_transaction().unwrap();
    for id in 4..604 {
        tx.execute(
            "INSERT INTO documents(id,source_id,external_id,canonical_url,title,category,published_at,collected_at,body_html,body_text,content_hash,historical)
             VALUES(?1,'one',?2,?3,'일반 공지','일반','2020-01-01','2020-01-01T00:00:00Z','본문','본문','hash',1)",
            params![id, id.to_string(), format!("https://example.edu/{id}")],
        ).unwrap();
    }
    tx.commit().unwrap();
    save_interest(&store, "장학", 5);

    let recommendations = store.personalization_recommendations(1).unwrap();
    assert_eq!(recommendations.items[0].item.id, 1);
    assert!(recommendations.items[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 분야 ‘장학’")));
}

#[test]
fn notification_score_outlives_recommendation_limits_and_reuses_ranking_reasons() {
    let (_directory, store) = store();
    save_interest(&store, "장학", 4);
    // Four days keeps the freshness bonus at (30 - 4) / 5 = 5 across the
    // UTC-day boundary that a notification scheduler also observes.
    let fresh = date_offset(4);
    let fresh_at = format!("{fresh}T09:00:00Z");
    // Older explicit-interest match (24 points: 12 + priority 4 * 3) plus enough
    // fresher matches (24 + 5 freshness points) to push document 2 past a small
    // recommendation limit without changing its own score.
    for id in 10..40 {
        add_document(
            &store,
            id,
            &format!("새 장학 소식 {id}"),
            "장학",
            &fresh,
            &fresh_at,
            false,
        );
    }

    let recommendations = store.personalization_recommendations(5).unwrap();
    assert!(!recommendations
        .items
        .iter()
        .any(|recommendation| recommendation.item.id == 2));
    let newest = recommendations
        .items
        .iter()
        .find(|recommendation| recommendation.item.id == 39)
        .unwrap();

    let unmatched_by_limit = store
        .personalization_notification_score(2)
        .unwrap()
        .unwrap();
    assert_eq!(unmatched_by_limit.document_id, 2);
    assert_eq!(unmatched_by_limit.score, 24);
    assert_eq!(
        unmatched_by_limit.reasons,
        vec!["관심 분야 ‘장학’에 맞는 공지".to_string()]
    );

    // The same document scored by both paths keeps identical score-bearing
    // reasons; only list-level notes are recommendation-only.
    let listed = store
        .personalization_notification_score(39)
        .unwrap()
        .unwrap();
    assert_eq!(listed.score, 29);
    assert_eq!(listed.reasons, newest.reasons);
    assert!(listed.reasons.iter().any(|reason| reason == "최근 게시"));
}

#[test]
fn notification_score_is_cold_start_deterministic_and_reason_free() {
    let (_directory, store) = store();
    let recent = date_offset(4);
    add_document(
        &store,
        5,
        "새 소식",
        "행사",
        &recent,
        &format!("{recent}T09:00:00Z"),
        false,
    );

    let first = store
        .personalization_notification_score(5)
        .unwrap()
        .unwrap();
    let second = store
        .personalization_notification_score(5)
        .unwrap()
        .unwrap();
    // Five freshness points from (30 - 4) / 5; no personalization signal exists,
    // so ranking reasons stay empty exactly like cold-start recommendation items.
    assert_eq!(first.score, 5);
    assert!(!first.has_preferences);
    assert!(first.reasons.is_empty());
    assert!(first.positive_interest_matches.is_empty());
    assert!(!first.explicit_interest_match);
    assert!(first.negative_interest_matches.is_empty());
    assert!(first.feedback.is_none());
    assert!(!first.positive_feedback);
    assert!(!first.negative_feedback);
    assert_eq!(first.document_id, 5);
    assert_eq!(first.score, second.score);
    assert_eq!(first.reasons, second.reasons);

    let historical = store
        .personalization_notification_score(1)
        .unwrap()
        .unwrap();
    assert_eq!(historical.score, 0);
    assert!(historical.reasons.is_empty());
}

#[test]
fn notification_score_exposes_interest_and_feedback_state() {
    let (_directory, store) = store();
    save_interest(&store, "장학", 4);

    let matched = store
        .personalization_notification_score(2)
        .unwrap()
        .unwrap();
    assert_eq!(matched.score, 24);
    assert_eq!(
        matched.reasons,
        vec!["관심 분야 ‘장학’에 맞는 공지".to_string()]
    );
    assert_eq!(matched.positive_interest_matches, vec!["장학"]);
    assert!(matched.explicit_interest_match);
    assert!(matched.negative_interest_matches.is_empty());
    assert!(matched.feedback.is_none());
    assert!(!matched.positive_feedback);
    assert!(!matched.negative_feedback);

    // A recent "not interested" rating floors the score instead of hiding the
    // document, and the state is visible to a conservative notification policy.
    store
        .personalization_set_feedback(2, Some("not_interested"))
        .unwrap();
    let suppressed = store
        .personalization_notification_score(2)
        .unwrap()
        .unwrap();
    assert_eq!(suppressed.feedback.as_deref(), Some("not_interested"));
    assert!(suppressed.negative_feedback);
    assert!(!suppressed.positive_feedback);
    assert_eq!(suppressed.score, -40);
    assert!(suppressed
        .reasons
        .iter()
        .any(|reason| reason.contains("관심 없음")));
    assert_eq!(suppressed.positive_interest_matches, vec!["장학"]);

    store.personalization_reset().unwrap();
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "장학".into(),
            aliases: vec![],
            priority: 5,
            polarity: "negative".into(),
        })
        .unwrap();
    let disliked = store
        .personalization_notification_score(2)
        .unwrap()
        .unwrap();
    // Negative explicit interest: -(12 + 5 * 3) on an otherwise historical item.
    assert_eq!(disliked.score, -27);
    assert_eq!(disliked.negative_interest_matches, vec!["장학"]);
    assert!(disliked.positive_interest_matches.is_empty());
    assert!(!disliked.explicit_interest_match);
    assert!(disliked
        .reasons
        .iter()
        .any(|reason| reason.contains("덜 보고 싶은 분야 ‘장학’")));
    assert!(!disliked.negative_feedback);
}

#[test]
fn notification_scores_are_ordered_deduplicated_and_respect_source_toggles() {
    let (_directory, store) = store();
    store.subscribe("one", true).unwrap();
    let subscribed = store
        .personalization_notification_score(1)
        .unwrap()
        .unwrap();
    assert_eq!(subscribed.score, 2);
    assert_eq!(subscribed.reasons, vec!["구독 중인 정보원".to_string()]);
    assert!(subscribed.has_preferences);

    let batch = store
        .personalization_notification_scores(&[3, 1, 3, 999])
        .unwrap();
    assert_eq!(
        batch
            .iter()
            .map(|score| score.document_id)
            .collect::<Vec<_>>(),
        vec![3, 1]
    );
    assert!(batch.iter().all(|score| score.score == 2));
    assert_eq!(
        store
            .personalization_notification_scores(&[1, 2, 3])
            .unwrap()
            .len(),
        3
    );

    store.set_enabled("test_extension", false).unwrap();
    assert!(store
        .personalization_notification_score(1)
        .unwrap()
        .is_none());
    assert!(store
        .personalization_notification_scores(&[1, 2, 3])
        .unwrap()
        .is_empty());

    store.set_enabled("test_extension", true).unwrap();
    assert_eq!(
        store
            .personalization_notification_scores(&[1, 1, 1])
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn notification_reasons_omit_list_ordering_notes() {
    let (_directory, store) = store();
    store
        .personalization_save_profile(&PersonalizationProfile {
            university: "다른대학교".into(),
            department: String::new(),
            study_level: String::new(),
        })
        .unwrap();

    let unmatched = store
        .personalization_notification_score(1)
        .unwrap()
        .unwrap();
    assert!(unmatched.has_preferences);
    assert_eq!(unmatched.score, 0);
    assert!(unmatched.reasons.is_empty());
    assert!(unmatched.positive_interest_matches.is_empty());

    let recommendation = store.personalization_recommendations(3).unwrap();
    let item = recommendation
        .items
        .iter()
        .find(|recommendation| recommendation.item.id == 1)
        .unwrap();
    assert!(item
        .reasons
        .iter()
        .any(|reason| reason.contains("보조 정렬")));
}

#[test]
fn notification_score_batch_is_bounded() {
    let (_directory, store) = store();
    for id in 100..360 {
        add_document(
            &store,
            id,
            &format!("일반 공지 {id}"),
            "일반",
            "2020-01-01",
            "2020-01-01T00:00:00Z",
            true,
        );
    }
    let ids = (100..360).collect::<Vec<i64>>();
    let scores = store.personalization_notification_scores(&ids).unwrap();
    assert_eq!(scores.len(), 256);
    assert_eq!(scores.first().unwrap().document_id, 100);
    assert_eq!(scores.last().unwrap().document_id, 355);
    assert!(scores.iter().all(|score| score.document_id >= 100));
}

#[test]
fn notification_score_reaches_documents_outside_every_recommendation_pool() {
    let (_directory, store) = store();
    save_interest(&store, "장학", 4);
    add_document(
        &store,
        4,
        "다른 행사 소식",
        "행사",
        "2020-01-01",
        "2020-01-01T12:00:00Z",
        true,
    );
    let tx = store.connection.unchecked_transaction().unwrap();
    // 600 fresher, non-matching notices keep document 4 out of the 500-document
    // recency pool and every other bounded candidate union.
    for id in 10..610 {
        tx.execute(
            "INSERT INTO documents(id,source_id,external_id,canonical_url,title,category,published_at,collected_at,body_html,body_text,content_hash,historical)
             VALUES(?1,'one',?2,?3,'일반 공지','일반','2021-01-01','2021-01-01T00:00:00Z','본문','본문','hash',1)",
            params![id, id.to_string(), format!("https://example.edu/{id}")],
        )
        .unwrap();
    }
    tx.commit().unwrap();

    let recommendations = store.personalization_recommendations(100).unwrap();
    assert!(recommendations
        .items
        .iter()
        .all(|recommendation| recommendation.item.id != 4));

    let score = store
        .personalization_notification_score(4)
        .unwrap()
        .unwrap();
    assert_eq!(score.document_id, 4);
    assert!(score.has_preferences);
    assert_eq!(score.score, 0);
    assert!(score.reasons.is_empty());
    assert!(score.positive_interest_matches.is_empty());
}

#[test]
fn trashed_notices_are_not_recommended_until_restored() {
    let (_directory, store) = store();
    save_interest(&store, "AI", 5);
    let ids = |store: &Store| {
        store
            .personalization_recommendations(10)
            .unwrap()
            .items
            .into_iter()
            .map(|item| item.item.id)
            .collect::<Vec<_>>()
    };
    assert!(ids(&store).contains(&1));
    store.trash_documents(&[1]).unwrap();
    assert!(!ids(&store).contains(&1));
    assert!(!ids(&store).is_empty());
    store.restore_documents(&[1]).unwrap();
    assert!(ids(&store).contains(&1));
}

/// Stores `document`'s latest-revision feed vector: `cos` × e0 + √(1−cos²) ×
/// e1, so its cosine with a pure e0 vector is `cos` up to int8 rounding.
fn feed_vector(store: &Store, document: i64, cos: f32) {
    let mut values = vec![0.0f32; rhythm_feed::DIMENSIONS];
    values[0] = cos;
    values[1] = (1.0 - cos * cos).sqrt();
    let vector = rhythm_feed::vector::encode(&[rhythm_feed::vector::quantize(&values).unwrap()]);
    store
        .connection
        .execute("UPDATE documents SET from_feed=1 WHERE id=?1", [document])
        .unwrap();
    store
        .connection
        .execute(
            "INSERT INTO feed_embeddings(document_id,revision_id,scope,vector)
             VALUES(?1,(SELECT MAX(id) FROM document_revisions WHERE document_id=?1),?2,?3)",
            params![
                document,
                format!("{}#test", crate::storage::intelligence::FEED_MODEL),
                vector
            ],
        )
        .unwrap();
}

fn notification_score(store: &Store, document: i64) -> (i32, Vec<String>) {
    let score = store
        .personalization_notification_score(document)
        .unwrap()
        .unwrap();
    (score.score, score.reasons)
}

#[test]
fn similarity_to_saved_notices_adds_a_bounded_named_term_only_with_ai_on() {
    let (_directory, store) = store();
    for id in 4..6 {
        add_document(
            &store,
            id,
            &format!("공지 {id}"),
            "기타",
            "2020-01-01",
            "2020-01-01T12:00:00Z",
            true,
        );
    }
    store.set_document_state(1, None, Some(true)).unwrap();
    // Cosines with the saved notice 1: 0.87 → floor(0.12 / 0.20 × 6) = 3,
    // 0.70 → below the floor, 1.0 → the cap of 6.
    for (id, cos) in [(1, 1.0), (2, 0.87), (3, 0.70), (4, 1.0)] {
        feed_vector(&store, id, cos);
    }
    let baseline: Vec<_> = (1..=5).map(|id| notification_score(&store, id)).collect();
    store.set_enabled(crate::extensions::AI, true).unwrap();
    let reason = "저장하거나 관심 표시한 ‘인공지능 연구 공지’ 공지와 비슷함".to_string();
    for (id, points) in [(1, 0), (2, 3), (3, 0), (4, 6), (5, 0)] {
        let (score, reasons) = notification_score(&store, id);
        let (base_score, base_reasons) = &baseline[id as usize - 1];
        assert_eq!(score - base_score, points, "document {id}");
        let mut expected = base_reasons.clone();
        if points > 0 {
            expected.push(reason.clone());
        }
        assert_eq!(reasons, expected, "document {id}");
    }
    let listed = store.personalization_recommendations(10).unwrap();
    let two = listed.items.iter().find(|item| item.item.id == 2).unwrap();
    assert!(two.reasons.contains(&reason));

    store.set_enabled(crate::extensions::AI, false).unwrap();
    assert_eq!(notification_score(&store, 4), baseline[3]);
}

#[test]
fn similarity_anchors_skip_disliked_trashed_and_expired_feedback() {
    let (_directory, store) = store();
    for id in 4..7 {
        add_document(
            &store,
            id,
            &format!("공지 {id}"),
            "기타",
            "2020-01-01",
            "2020-01-01T12:00:00Z",
            true,
        );
    }
    store.set_enabled(crate::extensions::AI, true).unwrap();
    for (id, cos) in [
        (1, 1.0),
        (2, 0.99),
        (3, 0.99),
        (4, 0.99),
        (5, 0.99),
        (6, 1.0),
    ] {
        feed_vector(&store, id, cos);
    }
    let points = |store: &Store, id: i64| {
        notification_score(store, id)
            .1
            .iter()
            .any(|reason| reason.ends_with("공지와 비슷함"))
    };
    // A recent "interested" notice is an anchor; one older than 365 days is not.
    store
        .personalization_set_feedback(1, Some("interested"))
        .unwrap();
    assert!(points(&store, 2));
    store
        .connection
        .execute(
            "UPDATE personalization_feedback SET updated_at='2020-01-01T00:00:00Z' WHERE document_id=1",
            [],
        )
        .unwrap();
    assert!(!points(&store, 2));

    // A not-interested notice at least as close cancels the term.
    store.set_document_state(1, None, Some(true)).unwrap();
    store.personalization_set_feedback(1, None).unwrap();
    assert!(points(&store, 2));
    store
        .personalization_set_feedback(6, Some("not_interested"))
        .unwrap();
    assert!(!points(&store, 2));
    store.personalization_set_feedback(6, None).unwrap();

    // A saved notice marked not interested, or moved to 휴지통, is no anchor.
    store
        .personalization_set_feedback(1, Some("not_interested"))
        .unwrap();
    assert!(!points(&store, 2));
    store.personalization_set_feedback(1, None).unwrap();
    store.trash_documents(&[1]).unwrap();
    assert!(!points(&store, 2));
    store.restore_documents(&[1]).unwrap();
    assert!(points(&store, 2));
}
