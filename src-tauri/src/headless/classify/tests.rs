//! The core's classification against a scripted shared embedding: a notice
//! is a record at once and takes its class when the embedding answers,
//! batches hold the newest notices outside 휴지통 and what the classifier
//! reads of them, a batch that fails twice goes one by one and a notice
//! that fails alone twice is set aside, a new text waits for its own class
//! and a new model replaces the old one's.
use std::collections::VecDeque;

use rhythm_device_sync::wire::core_link::EmbedAnswer;
use serde_json::Value;

use super::*;
use crate::archive::cybercampus::SOURCE_ID;
use crate::archive::model::ArticleInput;
use crate::device_sync::records::rhythm_tests::{clear, dirty};
use crate::device_sync::records::tests::projection;
use crate::headless::{EmbedExchange, Exchange, RelayRequest, School, ServerCore, CORE_ORIGIN};
use crate::storage::device_sync::SyncState;
use crate::storage::Store;

pub(in crate::headless) const MODEL: &str =
    "1111111111111111111111111111111111111111111111111111111111111111";
const OTHER_MODEL: &str = "2222222222222222222222222222222222222222222222222222222222222222";

/// The shared embedding as a test scripts it: what it answers next, the
/// batches it was asked. A notice whose title names 장학 is 장학, any other
/// 기타 with low confidence.
pub(in crate::headless) struct FakeEmbedding {
    /// Answers given before any other, in order.
    script: Mutex<VecDeque<EmbedAnswer>>,
    /// Without a script: unavailable for this reason, or embedded.
    unavailable: Mutex<Option<EmbedUnavailable>>,
    /// A batch with a notice of this title fails.
    poison: Mutex<Option<String>>,
    model: Mutex<String>,
    requests: Mutex<Vec<EmbedRequest>>,
}

impl Default for FakeEmbedding {
    fn default() -> Self {
        Self {
            script: Mutex::default(),
            unavailable: Mutex::default(),
            poison: Mutex::default(),
            model: Mutex::new(MODEL.to_owned()),
            requests: Mutex::default(),
        }
    }
}

/// The class the fake gives a title.
pub(in crate::headless) fn class_of(title: &str) -> (&'static str, f32, f32, bool) {
    if title.contains("장학") {
        ("장학", 0.81, 0.12, false)
    } else {
        ("기타", 0.42, 0.01, true)
    }
}

impl FakeEmbedding {
    pub(in crate::headless) fn answer(&self, request: EmbedRequest) -> EmbedAnswer {
        self.requests.lock().unwrap().push(request.clone());
        if let Some(answer) = self.script.lock().unwrap().pop_front() {
            return answer;
        }
        if let Some(reason) = *self.unavailable.lock().unwrap() {
            return EmbedAnswer::unavailable(reason);
        }
        let poison = self.poison.lock().unwrap().clone();
        if request
            .notices
            .iter()
            .any(|notice| Some(&notice.title) == poison.as_ref())
        {
            return EmbedAnswer::Unavailable {
                reason: EmbedUnavailable::Failed,
                retry_after_ms: Some(0),
            };
        }
        EmbedAnswer::Embedded {
            model: self.model.lock().unwrap().clone(),
            config_hash: request.config_hash.clone(),
            notices: request
                .notices
                .iter()
                .map(|notice| {
                    let (category, score, margin, low_confidence) = class_of(&notice.title);
                    EmbeddedNotice {
                        vector: vec![0.6, 0.8],
                        category: category.to_owned(),
                        score,
                        margin,
                        low_confidence,
                    }
                })
                .collect(),
        }
    }

    pub(in crate::headless) fn set_unavailable(&self, reason: Option<EmbedUnavailable>) {
        *self.unavailable.lock().unwrap() = reason;
    }

    fn next(&self, answer: EmbedAnswer) {
        self.script.lock().unwrap().push_back(answer);
    }

    /// The titles of each batch asked, in order.
    pub(in crate::headless) fn batches(&self) -> Vec<Vec<String>> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| {
                request
                    .notices
                    .iter()
                    .map(|notice| notice.title.clone())
                    .collect()
            })
            .collect()
    }
}

impl Relay for FakeEmbedding {
    fn exchange(&self, _request: RelayRequest) -> Exchange {
        Box::pin(async { Err(RelayError::Unreachable) })
    }

    fn embed(&self, request: EmbedRequest) -> EmbedExchange {
        let answer = self.answer(request);
        Box::pin(async move { Ok(answer) })
    }
}

/// A core's profile, paired as a core is, before it starts: the test runs
/// its classifier's passes by hand.
struct Setup {
    core: ServerCore,
    embedding: Arc<FakeEmbedding>,
    _directory: tempfile::TempDir,
}

impl Setup {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let embedding = Arc::new(FakeEmbedding::default());
        let core = ServerCore::open(
            &directory.path().join("core"),
            embedding.clone(),
            School::scripted(
                Arc::new(crate::archive::cybercampus::tests::Fake::default()),
                Arc::new(crate::headless::school::FreeTurns::default()),
            ),
        )
        .unwrap();
        let setup = Self {
            core,
            embedding,
            _directory: directory,
        };
        setup.with(|store| {
            assert!(store
                .device_sync_pair(
                    CORE_ORIGIN,
                    "0190d5c2-0000-7000-8000-0000000005ac",
                    "0190d5c4-0000-7000-8000-00000000e70c",
                    "Rhythm 서버",
                )
                .unwrap());
            store.device_sync_set_state(SyncState::On).unwrap();
            clear(store);
        });
        setup
    }

    fn with<T>(&self, operation: impl FnOnce(&Store) -> T) -> T {
        operation(&self.core.core.store.lock().unwrap())
    }

    fn notice(&self, external_id: &str, title: &str, body: &str) -> i64 {
        self.with(|store| {
            store
                .upsert_article(SOURCE_ID, &article(external_id, title, body), false)
                .unwrap()
                .0
        })
    }

    async fn pass(&self) -> Pause {
        self.core.classifier.pass().await
    }

    /// The `classification` of each course notice record, by external id.
    fn classes(&self) -> Vec<(String, Value)> {
        self.with(projection)
            .into_iter()
            .filter(|((kind, _), _)| kind == "course_notice")
            .map(|((_, key), body)| {
                let external = serde_json::from_str::<Vec<String>>(&key).unwrap()[1].clone();
                let class = match &body.fields()["classification"] {
                    Value::String(text) => serde_json::from_str(text).unwrap(),
                    other => other.clone(),
                };
                (external, class)
            })
            .collect()
    }

    /// The stored classes: notice, model, category.
    fn rows(&self) -> Vec<(i64, String, String)> {
        self.with(|store| {
            crate::device_sync::records::tests::with_connection(store, |connection| {
                connection
                    .prepare(
                        "SELECT document_id,model_sha256,category FROM notice_classifications
                         ORDER BY document_id,model_sha256",
                    )
                    .unwrap()
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap()
            })
        })
    }
}

fn article(external_id: &str, title: &str, body: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: "https://eclass.sogang.ac.kr/ilos/main/main_form.acl".into(),
        title: title.into(),
        author: Some("김교수".into()),
        category: Some("자료구조".into()),
        published_at: "2026-09-01".into(),
        modified_at: Some("list:0".into()),
        original: "<html></html>".into(),
        unsupported_body: false,
        body_html: format!("<p>{body}</p>"),
        body_text: body.into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

fn expected(title: &str, model: &str) -> Value {
    let (category, score, margin, low_confidence) = class_of(title);
    serde_json::json!({
        "category": category,
        "config_hash": config_hash(),
        "low_confidence": low_confidence,
        "margin": f64::from(margin),
        "model_sha256": model,
        "score": f64::from(score),
    })
}

#[tokio::test]
async fn a_notice_leaves_at_once_and_its_record_takes_its_class_when_the_embedding_answers() {
    let setup = Setup::new();
    setup
        .embedding
        .set_unavailable(Some(EmbedUnavailable::NoModel));
    setup.notice(
        "A2026-1",
        "국가장학금 신청 안내",
        "신청 기간은 9월 10일까지",
    );
    // The notice is a record at once, without a class.
    assert_eq!(
        setup.classes(),
        [("A2026-1".to_owned(), Value::Null)],
        "the notice does not wait for its class"
    );
    // No model on the server: nothing is stored, and the core asks again
    // after a while.
    assert_eq!(setup.pass().await, Pause::Until(NO_ENGINE_WAIT));
    assert_eq!(setup.embedding.batches(), [["국가장학금 신청 안내"]]);
    assert_eq!(
        setup.embedding.requests.lock().unwrap()[0].config_hash,
        config_hash()
    );
    assert!(setup.rows().is_empty());
    assert_eq!(setup.classes()[0].1, Value::Null);
    setup
        .embedding
        .set_unavailable(Some(EmbedUnavailable::NoEngine));
    assert_eq!(setup.pass().await, Pause::Until(NO_ENGINE_WAIT));

    // The model is there: the class is stored as the app stores a local
    // one, and the record carries it, marked for the next round.
    setup.with(clear);
    setup.embedding.set_unavailable(None);
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(
        setup.classes(),
        [(
            "A2026-1".to_owned(),
            expected("국가장학금 신청 안내", MODEL)
        )]
    );
    assert!(setup
        .with(dirty)
        .iter()
        .any(|(kind, _)| kind == "course_notice"));
    let vectors: i64 = setup.with(|store| {
        crate::device_sync::records::tests::with_connection(store, |connection| {
            connection
                .query_row(
                    "SELECT count(*) FROM notice_embeddings WHERE model_sha256=?1",
                    [MODEL],
                    |row| row.get(0),
                )
                .unwrap()
        })
    });
    assert_eq!(vectors, 1);
    // Nothing more to classify.
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    assert_eq!(setup.embedding.batches().len(), 3);
}

#[tokio::test]
async fn batches_hold_the_newest_notices_outside_the_trash_and_what_the_classifier_reads() {
    let setup = Setup::new();
    let long_title = format!("장학 {}", "가".repeat(4000));
    let long_body = "나".repeat(3000);
    setup.notice("A-1", "첫째", "본문");
    setup.notice("A-2", &long_title, &long_body);
    let trashed = setup.notice("A-3", "휴지통에 넣은 공지", "본문");
    setup.notice("A-4", "넷째", "본문");
    setup.notice("A-5", "다섯째", "본문");
    setup.notice("A-6", "여섯째", "본문");
    setup.with(|store| store.trash_documents(&[trashed]).unwrap());
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    let requests = setup.embedding.requests.lock().unwrap().clone();
    let titles: Vec<Vec<&str>> = requests
        .iter()
        .map(|request| {
            request
                .notices
                .iter()
                .map(|notice| {
                    if notice.title.len() > 100 {
                        "긴 제목"
                    } else {
                        notice.title.as_str()
                    }
                })
                .collect()
        })
        .collect();
    assert_eq!(
        titles,
        [vec!["여섯째", "다섯째", "넷째", "긴 제목"], vec!["첫째"]],
        "four at a time, newest first, none from 휴지통"
    );
    let long = &requests[0].notices[3];
    assert!(long.title.len() <= TITLE_BYTES && long.title.starts_with("장학 가"));
    assert_eq!(long.body.chars().count(), BODY_CHARS);
    for request in &requests {
        assert!(request.to_body().unwrap().len() <= MAX_EMBED_REQUEST_BYTES);
    }
    let classes = setup.classes();
    assert_eq!(classes.len(), 6);
    for (external, class) in classes {
        assert_eq!(class.is_null(), external == "A-3", "{external}");
    }
}

#[tokio::test]
async fn a_batch_that_fails_twice_goes_one_by_one_and_a_notice_failing_alone_twice_waits() {
    let setup = Setup::new();
    setup.notice("A-1", "첫째", "본문");
    setup.notice("A-2", "둘째", "본문");
    setup.notice("A-3", "엔진을 멈추는 공지", "본문");
    *setup.embedding.poison.lock().unwrap() = Some("엔진을 멈추는 공지".into());
    for _ in 0..4 {
        assert_eq!(setup.pass().await, Pause::Now);
    }
    // The supervisor says when to ask again: the core waits that long,
    // whatever wakes it.
    setup.embedding.next(EmbedAnswer::Unavailable {
        reason: EmbedUnavailable::Failed,
        retry_after_ms: Some(30_000),
    });
    assert_eq!(setup.pass().await, Pause::Firm(Duration::from_secs(30)));
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    let all = vec![
        "엔진을 멈추는 공지".to_owned(),
        "둘째".to_owned(),
        "첫째".to_owned(),
    ];
    let alone = |title: &str| vec![title.to_owned()];
    assert_eq!(
        setup.embedding.batches(),
        [
            all.clone(),
            all,
            alone("엔진을 멈추는 공지"),
            alone("엔진을 멈추는 공지"),
            alone("둘째"),
            alone("둘째"),
            // After a success, batches again: without the one set aside.
            alone("첫째"),
        ]
    );
    let classes = setup.classes();
    assert_eq!(
        classes
            .iter()
            .map(|(external, class)| (external.as_str(), class.is_null()))
            .collect::<Vec<_>>(),
        [("A-1", false), ("A-2", false), ("A-3", true)]
    );
    assert!(setup
        .core
        .classifier
        .memory()
        .aside
        .values()
        .all(|until| *until > Instant::now() + ASIDE - Duration::from_secs(60)));
}

#[tokio::test]
async fn an_answer_that_does_not_match_its_batch_stores_nothing() {
    let setup = Setup::new();
    setup.notice("A-1", "첫째", "본문");
    setup.notice("A-2", "둘째", "본문");
    let one = EmbeddedNotice {
        vector: vec![1.0],
        category: "기타".into(),
        score: 0.1,
        margin: 0.0,
        low_confidence: true,
    };
    for answer in [
        EmbedAnswer::Embedded {
            model: MODEL.into(),
            config_hash: config_hash().into(),
            notices: vec![one.clone()],
        },
        EmbedAnswer::Embedded {
            model: MODEL.into(),
            config_hash: "3".repeat(64),
            notices: vec![one.clone(), one.clone()],
        },
        EmbedAnswer::Embedded {
            model: "model".into(),
            config_hash: config_hash().into(),
            notices: vec![one.clone(), one],
        },
    ] {
        setup.embedding.next(answer);
        assert_eq!(setup.pass().await, Pause::Until(LOOK));
    }
    assert!(setup.rows().is_empty());
    // A class the store refuses sets its notice aside instead of asking
    // for it again and again.
    setup.embedding.next(EmbedAnswer::Embedded {
        model: MODEL.into(),
        config_hash: config_hash().into(),
        notices: vec![
            EmbeddedNotice {
                vector: vec![1.0],
                category: "없는 범주".into(),
                score: 0.9,
                margin: 0.1,
                low_confidence: false,
            },
            EmbeddedNotice {
                vector: vec![1.0],
                category: "기타".into(),
                score: 0.3,
                margin: 0.0,
                low_confidence: true,
            },
        ],
    });
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    assert_eq!(setup.rows().len(), 1);
    assert_eq!(setup.core.classifier.memory().aside.len(), 1);
}

#[tokio::test]
async fn a_new_text_waits_for_its_own_class_and_a_new_model_replaces_the_old() {
    let setup = Setup::new();
    let first = setup.notice("A-1", "장학 안내", "본문");
    let second = setup.notice("A-2", "수업 공지", "본문");
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    assert_eq!(
        setup.classes(),
        [
            ("A-1".to_owned(), expected("장학 안내", MODEL)),
            ("A-2".to_owned(), expected("수업 공지", MODEL)),
        ]
    );
    // A new text of the notice: its record leaves without the old class,
    // and takes its own.
    setup.notice("A-1", "장학 안내 (수정)", "고친 본문");
    assert_eq!(setup.classes()[0].1, Value::Null);
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.classes()[0].1, expected("장학 안내 (수정)", MODEL));

    // The server's model changed (a new pin): the core hears it with the
    // next notice, and every class is made again under it, replacing the
    // old model's.
    *setup.embedding.model.lock().unwrap() = OTHER_MODEL.to_owned();
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    let third = setup.notice("A-3", "새 공지", "본문");
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Now);
    assert_eq!(setup.pass().await, Pause::Until(LOOK));
    let batches = setup.embedding.batches();
    assert_eq!(
        batches[batches.len() - 2..],
        [
            vec!["새 공지".to_owned()],
            vec!["장학 안내 (수정)".to_owned(), "수업 공지".to_owned()],
        ]
    );
    let latest: Vec<(i64, String)> = setup
        .rows()
        .into_iter()
        .filter(|(_, model, _)| model == OTHER_MODEL)
        .map(|(document, _, category)| (document, category))
        .collect();
    assert_eq!(
        latest,
        [
            (first, "장학".to_owned()),
            (second, "기타".to_owned()),
            (third, "기타".to_owned()),
        ]
    );
    // Only the old revision's class stays under the old model.
    assert_eq!(
        setup
            .rows()
            .iter()
            .filter(|(_, model, _)| model == MODEL)
            .count(),
        1
    );
    for (_, class) in setup.classes() {
        assert_eq!(class["model_sha256"], OTHER_MODEL);
    }
}
