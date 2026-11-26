//! A device writes the course notices it receives into its archive (B35):
//! sanitized again, with the server's files named by hash, read back as
//! they came, and without a mark of its own.
use rhythm_device_sync::State;
use serde_json::{json, Value};

use super::tests::{notice, profile};
use super::*;
use crate::device_sync::records::rhythm_tests::{clear, dirty, key, read, write};
use crate::storage::Store;

const PDF: &str = "1f9d4f0c3a1e5b6d7c8e9fa0b1c2d3e4f5061728394a5b6c7d8e9f0a1b2c3d4e";
const URL: &str = "https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=7";

fn record(external: &str, title: &str, html: Value, hash: &str) -> (RecordKey, State) {
    let files = json!([{
        "url": URL, "name": "1주차.pdf", "kind": "attachment",
        "mime": "application/pdf", "bytes": 1234, "sha256": PDF,
    }]);
    let body = json!({
        "source_id": SOURCE_ID,
        "external_id": external,
        "title": title,
        "author": "김교수",
        "category": "자료구조",
        "published_at": "2026-09-01",
        "body_html": html,
        "body_text": "본문",
        "content_hash": hash,
        "files": files.to_string(),
    });
    (
        key(&[SOURCE_ID, external]),
        State::Live(Body::from_value(&body).unwrap()),
    )
}

/// The device's archived notice: (title, html, text, revisions, historical).
fn archived(store: &Store, external: &str) -> Option<(String, String, String, i64, bool)> {
    let id = store.document_id(SOURCE_ID, external).unwrap()?;
    Some(super::super::tests::with_connection(store, |connection| {
        connection
            .query_row(
                "SELECT title,body_html,body_text,
                        (SELECT COUNT(*) FROM document_revisions WHERE document_id=d.id),historical
                 FROM documents d WHERE id=?1",
                [id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap()
    }))
}

/// A file of the notice as the device keeps it: (url, kind, status, sha256, bytes).
type Kept = (String, String, String, Option<String>, Option<i64>);

/// The device's files of the notice.
fn files(store: &Store, external: &str) -> Vec<Kept> {
    let id = store.document_id(SOURCE_ID, external).unwrap().unwrap();
    super::super::tests::with_connection(store, |connection| {
        let mut statement = connection
            .prepare(
                "SELECT url,kind,status,sha256,bytes FROM resources
                 WHERE document_id=?1 AND revision_id=(SELECT MAX(id) FROM document_revisions WHERE document_id=?1)
                 ORDER BY kind,url",
            )
            .unwrap();
        let rows = statement
            .query_map([id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        rows
    })
}

/// What the server sends is sanitized here again: a script, an event
/// handler and a `javascript:` link go, the text and an eClass image stay.
/// The record reads back as it came, and the device marks nothing.
#[test]
fn a_received_notice_is_archived_sanitized_again_with_the_servers_files() {
    let (_directory, device) = profile("https://sync.example");
    clear(&device);
    let html = json!(concat!(
        "<p onclick=\"steal()\">첫 수업은 <b>온라인</b>입니다.</p>",
        "<script>fetch('https://evil.example')</script>",
        "<a href=\"javascript:alert(1)\">눌러 보기</a>",
        "<img data-resource-url=\"https://eclass.sogang.ac.kr/ilos/img/a.png\" alt=\"안내\">",
        "<iframe src=\"https://evil.example\"></iframe>"
    ));
    let (first, state) = record("A2026-9000001", "첫 수업 안내", html, "server-hash");
    write(&device, RECORD, &first, state.clone()).unwrap();

    let (title, html, text, revisions, historical) = archived(&device, "A2026-9000001").unwrap();
    assert_eq!(title, "첫 수업 안내");
    assert_eq!(revisions, 1);
    assert!(
        historical,
        "nothing is new before this device's first fetch"
    );
    for unsafe_part in [
        "script",
        "onclick",
        "javascript",
        "iframe",
        "evil.example",
        "steal",
    ] {
        assert!(!html.contains(unsafe_part), "{unsafe_part} in {html}");
    }
    assert!(html.contains("<b>온라인</b>"), "{html}");
    assert!(
        html.contains("data-resource-url=\"https://eclass.sogang.ac.kr/ilos/img/a.png\""),
        "{html}"
    );
    assert!(text.contains("첫 수업은"), "{text}");
    // The server's file waits with its hash; the image the body names waits
    // without one (the server sent no such file).
    assert_eq!(
        files(&device, "A2026-9000001"),
        vec![
            (
                URL.to_owned(),
                "attachment".to_owned(),
                "pending".to_owned(),
                Some(PDF.to_owned()),
                Some(1234)
            ),
            (
                "https://eclass.sogang.ac.kr/ilos/img/a.png".to_owned(),
                "image".to_owned(),
                "pending".to_owned(),
                None,
                None
            ),
        ]
    );
    assert_eq!(read(&device, RECORD, &first).as_ref(), state.body());
    assert!(dirty(&device).is_empty(), "{:?}", dirty(&device));
}

/// A notice this device fetched itself before the login moved stays as it
/// is when the server's has its content; a change becomes a revision, as
/// the device's own fetch would make it, and counts as new once this
/// device's first fetch is done.
#[test]
fn a_notice_here_with_the_servers_content_stays_and_a_change_is_a_revision() {
    let (_directory, device) = profile("https://sync.example");
    let own = notice("A2026-9000002", "과제 안내");
    device.upsert_article(SOURCE_ID, &own, true).unwrap();
    device.mark_seed_complete(SOURCE_ID).unwrap();
    let hash = super::super::tests::with_connection(&device, |connection| {
        connection
            .query_row(
                "SELECT content_hash FROM documents WHERE external_id='A2026-9000002'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
    });
    clear(&device);
    let (same, state) = record(
        "A2026-9000002",
        "과제 안내",
        json!("<p>과제 안내</p>"),
        &hash,
    );
    write(&device, RECORD, &same, state).unwrap();
    let (title, _, _, revisions, historical) = archived(&device, "A2026-9000002").unwrap();
    assert_eq!(
        (title.as_str(), revisions, historical),
        ("과제 안내", 1, true)
    );

    let (changed, state) = record_changed("A2026-9000002");
    write(&device, RECORD, &changed, state.clone()).unwrap();
    let (title, html, _, revisions, _) = archived(&device, "A2026-9000002").unwrap();
    assert_eq!((title.as_str(), revisions), ("과제 안내 (수정)", 2));
    assert!(html.contains("마감이 바뀌었습니다"), "{html}");
    // The same record again adds nothing.
    write(&device, RECORD, &changed, state).unwrap();
    assert_eq!(archived(&device, "A2026-9000002").unwrap().3, 2);

    // A notice new to a device whose first fetch is done is new.
    let (fresh, state) = record("A2026-9000003", "새 공지", json!("<p>새 공지</p>"), "h3");
    write(&device, RECORD, &fresh, state).unwrap();
    assert!(!archived(&device, "A2026-9000003").unwrap().4);
    assert!(dirty(&device).is_empty(), "{:?}", dirty(&device));
}

fn record_changed(external: &str) -> (RecordKey, State) {
    record(
        external,
        "과제 안내 (수정)",
        json!("<p>마감이 바뀌었습니다.</p>"),
        "changed-hash",
    )
}

/// What the archive cannot hold stays parked only: a notice deleted here
/// for good, a record without its fields, a body without text or files.
/// A deletion leaves the archived notice.
#[test]
fn what_the_archive_cannot_hold_stays_parked_only() {
    let (_directory, device) = profile("https://sync.example");
    device
        .upsert_article(SOURCE_ID, &notice("A2026-9000004", "지운 공지"), false)
        .unwrap();
    let id = device
        .document_id(SOURCE_ID, "A2026-9000004")
        .unwrap()
        .unwrap();
    device.trash_documents(&[id]).unwrap();
    device.purge_trashed(Some(&[id])).unwrap();
    let (gone, state) = record("A2026-9000004", "지운 공지", json!("<p>다시</p>"), "h4");
    write(&device, RECORD, &gone, state.clone()).unwrap();
    assert_eq!(
        device.document_id(SOURCE_ID, "A2026-9000004").unwrap(),
        None
    );
    assert_eq!(read(&device, RECORD, &gone).as_ref(), state.body());

    let bare = key(&[SOURCE_ID, "A2026-9000005"]);
    let state = State::Live(Body::from_value(&json!({"title": "제목만"})).unwrap());
    write(&device, RECORD, &bare, state.clone()).unwrap();
    assert_eq!(
        device.document_id(SOURCE_ID, "A2026-9000005").unwrap(),
        None
    );
    assert_eq!(read(&device, RECORD, &bare).as_ref(), state.body());

    let (empty, state) = record(
        "A2026-9000006",
        "빈 공지",
        json!("<script>x()</script>"),
        "h6",
    );
    let mut fields = state.body().unwrap().fields();
    fields.insert("files".into(), json!("[]"));
    fields.insert("body_text".into(), json!(""));
    write(
        &device,
        RECORD,
        &empty,
        State::Live(Body::new(&fields).unwrap()),
    )
    .unwrap();
    assert_eq!(
        device.document_id(SOURCE_ID, "A2026-9000006").unwrap(),
        None
    );

    let (kept, state) = record("A2026-9000007", "남는 공지", json!("<p>남는다</p>"), "h7");
    write(&device, RECORD, &kept, state).unwrap();
    write(&device, RECORD, &kept, State::Deleted).unwrap();
    assert!(archived(&device, "A2026-9000007").is_some());
    assert_eq!(read(&device, RECORD, &kept), None);
}

#[test]
fn a_files_hash_is_64_lowercase_hex() {
    assert!(is_sha256(PDF));
    assert!(!is_sha256(&PDF.to_uppercase()));
    assert!(!is_sha256(&PDF[1..]));
    assert!(!is_sha256("../../etc/passwd"));
}

/// The server's class of the notice (K4) becomes the notice's row under the
/// server's model and this build's contract, as a local model's would; one
/// of another contract or an unknown category is left out. A class that
/// comes later, with the same text, is kept as well.
#[test]
fn the_servers_class_is_the_notices_row_under_its_model() {
    let (_directory, device) = profile("https://sync.example");
    clear(&device);
    let model = "a".repeat(64);
    let config = crate::intelligence::classification::config_hash();
    let with_class = |external: &str, class: Value| {
        let (key, state) = record(
            external,
            "장학 안내",
            json!("<p>장학금 신청</p>"),
            "h-class",
        );
        let mut fields = state.body().unwrap().fields();
        fields.insert("classification".into(), class);
        (key, State::Live(Body::new(&fields).unwrap()))
    };
    let class = |config: &str, category: &str| {
        json!(
            json!({"model_sha256": model, "config_hash": config, "category": category,
                     "score": 0.61, "margin": 0.12, "low_confidence": false})
            .to_string()
        )
    };
    let (first, state) = with_class("A2026-9000010", Value::Null);
    write(&device, RECORD, &first, state).unwrap();
    let id = device
        .document_id(SOURCE_ID, "A2026-9000010")
        .unwrap()
        .unwrap();
    let classes = |id: i64| {
        device
            .ai_classifications_for_documents(&[id], Some((&model, config)))
            .unwrap()
            .into_iter()
            .map(|class| class.category)
            .collect::<Vec<_>>()
    };
    assert!(classes(id).is_empty(), "no class yet");
    let (later, state) = with_class("A2026-9000010", class(config, "장학"));
    write(&device, RECORD, &later, state.clone()).unwrap();
    assert_eq!(classes(id), ["장학"]);
    assert_eq!(read(&device, RECORD, &later).as_ref(), state.body());
    assert_eq!(
        archived(&device, "A2026-9000010").unwrap().3,
        1,
        "the same text"
    );

    for (external, refused) in [
        ("A2026-9000011", class("another-contract", "장학")),
        ("A2026-9000012", class(config, "날씨")),
        ("A2026-9000013", json!("not json")),
    ] {
        let (key, state) = with_class(external, refused);
        write(&device, RECORD, &key, state).unwrap();
        let id = device.document_id(SOURCE_ID, external).unwrap().unwrap();
        assert!(classes(id).is_empty(), "{external}");
    }
    assert!(dirty(&device).is_empty(), "{:?}", dirty(&device));
}

/// A device without a local model (a phone, a new computer's profile) shows
/// the classes its account's server sent: with no embedding model chosen
/// here, a profile holding course notices from its server reads classes under
/// the catalog's pinned model, the one the server runs. A profile without
/// them (no server, or pairing mode) reads none, as before, even with a row
/// of that model in it (a restored backup's whose model is not here).
#[test]
fn a_device_without_a_local_model_shows_the_servers_class() {
    let (_directory, device) = profile("https://sync.example");
    clear(&device);
    device.set_enabled(crate::extensions::AI, true).unwrap();
    let pinned = crate::intelligence::models::catalog()
        .into_iter()
        .find(|entry| entry.kind == "embedding")
        .unwrap()
        .sha256;
    let config = crate::intelligence::classification::config_hash();
    let scholarship = |page: &crate::archive::model::ArchivePage| {
        let counts = page.ai_categories.as_ref().unwrap();
        counts
            .counts
            .iter()
            .find(|row| row.category == "장학")
            .unwrap()
            .count
    };
    let query = |ai_category: Option<&str>| {
        device
            .archive_query(&crate::archive::model::ArchiveQuery {
                ai_category: ai_category.map(str::to_owned),
                limit: Some(30),
                ..Default::default()
            })
            .unwrap()
    };
    let (restored, _) = device
        .upsert_article(SOURCE_ID, &notice("A2026-9000020", "장학 설명회"), false)
        .unwrap();
    super::super::tests::with_connection(&device, |connection| {
        connection
            .execute(
                "INSERT INTO notice_classifications(document_id,revision_id,model_sha256,config_hash,category,score,margin,low_confidence)
                 SELECT ?1,MAX(id),?2,?3,'장학',0.8,0.2,0 FROM document_revisions WHERE document_id=?1",
                rusqlite::params![restored, pinned, config],
            )
            .unwrap();
    });
    assert_eq!(device.ai_classification_model_sha().unwrap(), None);
    assert_eq!(query(Some("장학")).total, 0);
    assert_eq!(scholarship(&query(None)), 0);

    let (key, state) = record(
        "A2026-9000021",
        "장학 안내",
        json!("<p>장학금 신청</p>"),
        "h-pinned",
    );
    let mut fields = state.body().unwrap().fields();
    fields.insert(
        "classification".into(),
        json!(
            json!({"model_sha256": pinned, "config_hash": config, "category": "장학",
                     "score": 0.81, "margin": 0.2, "low_confidence": false})
            .to_string()
        ),
    );
    write(
        &device,
        RECORD,
        &key,
        State::Live(Body::new(&fields).unwrap()),
    )
    .unwrap();
    let id = device
        .document_id(SOURCE_ID, "A2026-9000021")
        .unwrap()
        .unwrap();
    assert_eq!(
        device.ai_classification_model_sha().unwrap().as_deref(),
        Some(pinned.as_str())
    );
    let page = query(Some("장학"));
    let mut found = page.items.iter().map(|item| item.id).collect::<Vec<_>>();
    found.sort_unstable();
    assert_eq!(found, [restored, id]);
    assert_eq!(scholarship(&query(None)), 2);
    let shown = device
        .ai_classifications_for_documents(&[id], Some((&pinned, config)))
        .unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].category, "장학");
}
