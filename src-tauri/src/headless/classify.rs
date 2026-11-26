//! The server's classification (PHASE8-PLAN §2.2, §2.7, K4): a server's core
//! classifies the account's course notices with its supervisor's shared
//! embedding, as a device classifies its own with its local model
//! (`intelligence/classification.rs`): the latest revision of each
//! 사이버캠퍼스 notice outside 휴지통, its title and first 1,000 characters,
//! under `rhythm_embed`'s contract. The class is stored as the app stores a
//! local one (`notice_embeddings`, `notice_classifications` under the
//! model's SHA-256 and the config hash), one model's per revision, and
//! reaches the account's devices in the notice's `course_notice` record
//! (`classification`).
//!
//! A notice never waits for its class: the fetch stores it and its record
//! leaves at once, without one; the class follows in the same record once
//! the embedding answers. Without an engine or the model on the server the
//! core asks again after [`NO_ENGINE_WAIT`] (or after its next fetch); a
//! failed engine is asked again when the supervisor says, and a batch that
//! fails twice in a row is sent one notice at a time, so a notice that
//! fails alone twice is set aside for [`ASIDE`] instead of stopping every
//! account's batches. One batch at a time: the supervisor keeps each
//! account's waiting batches few. No notice's text reaches the log.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rhythm_device_sync::wire::core_link::{
    EmbedAnswer, EmbedNotice, EmbedRequest, EmbedUnavailable, EmbeddedNotice, MAX_EMBED_NOTICES,
    MAX_EMBED_REQUEST_BYTES,
};
use tokio::sync::Notify;

use super::{Relay, RelayError};
use crate::archive::sync::with_store;
use crate::intelligence::classification::config_hash;
use crate::state::Core;
use crate::storage::intelligence::ClassificationWrite;

/// How often the core looks for a notice without a class when nothing
/// woke it (a fetch wakes it).
const LOOK: Duration = Duration::from_secs(10 * 60);
/// How long the core waits before asking a server without an engine or
/// its model again.
pub(super) const NO_ENGINE_WAIT: Duration = Duration::from_secs(10 * 60);
/// The wait when the account's batches are full, the link is down or the
/// supervisor is stopping.
const SHORT_WAIT: Duration = Duration::from_secs(5);
const LINK_WAIT: Duration = Duration::from_secs(60);
/// The wait after a batch of another contract: the server and the core
/// are updated together, so this lasts until one of them is.
const MISMATCH_WAIT: Duration = Duration::from_secs(60 * 60);
/// How long a notice that failed alone twice is left out.
pub(super) const ASIDE: Duration = Duration::from_secs(6 * 60 * 60);
/// The most candidates read at once; those set aside are skipped among them.
const CANDIDATES: u32 = 100;
/// A title past this many bytes is cut: the classifier's input is cut at
/// 7 KiB (`rhythm_embed::input`), so the class is the same.
const TITLE_BYTES: usize = 7 * 1024;
/// The body characters the classifier reads.
const BODY_CHARS: usize = 1000;

/// One notice revision.
type Revision = (i64, i64);

/// When the loop looks again.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Pause {
    /// At once: there may be more to classify.
    Now,
    /// After the wait, or sooner when a fetch wakes it.
    Until(Duration),
    /// After the wait, whatever wakes it: the supervisor said when.
    Firm(Duration),
}

#[derive(Default)]
struct Memory {
    /// The model the shared embedding last answered with: until it is
    /// known, a notice with a class from any model has one.
    model: Option<String>,
    /// The batch of the last answer, when it failed.
    failed: Option<Vec<Revision>>,
    /// One notice at a time, after a batch failed twice in a row.
    alone: bool,
    /// Notices left out, until when.
    aside: HashMap<Revision, Instant>,
    /// The last outcome the log named, so a long wait is said once.
    said: Option<&'static str>,
}

/// The core's classification.
pub(super) struct Classifier {
    core: Arc<Core>,
    relay: Arc<dyn Relay>,
    wake: Arc<Notify>,
    memory: Mutex<Memory>,
}

/// A text cut to at most `limit` bytes at a character's end.
fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Classifier {
    /// The classifier of `core`, asking `relay`'s supervisor; `wake` is
    /// notified after each fetch.
    pub(super) fn new(core: Arc<Core>, relay: Arc<dyn Relay>, wake: Arc<Notify>) -> Self {
        Self {
            core,
            relay,
            wake,
            memory: Mutex::new(Memory::default()),
        }
    }

    /// Looks now, as after a fetch.
    #[cfg(test)]
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Classifies until the core stops.
    pub(super) async fn run(self: Arc<Self>) {
        loop {
            match self.pass().await {
                Pause::Now => tokio::task::yield_now().await,
                Pause::Until(wait) => {
                    tokio::select! {
                        () = self.wake.notified() => {}
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                Pause::Firm(wait) => tokio::time::sleep(wait).await,
            }
        }
    }

    /// Logs `outcome` when it is not the last one logged.
    fn say(&self, outcome: &'static str, line: &str) {
        let mut memory = self.memory();
        if memory.said != Some(outcome) {
            memory.said = Some(outcome);
            drop(memory);
            eprintln!("분류: {line}");
        }
    }

    /// The next batch: the newest notices without a class, but those set
    /// aside, up to [`MAX_EMBED_NOTICES`] (one while a failed batch is
    /// split), with what the classifier reads of each.
    fn batch(&self) -> Result<Vec<(Revision, EmbedNotice)>, String> {
        let (model, alone) = {
            let mut memory = self.memory();
            let now = Instant::now();
            memory.aside.retain(|_, until| *until > now);
            (memory.model.clone(), memory.alone)
        };
        let candidates = with_store(&self.core.store, |store| {
            store.server_classification_candidates(model.as_deref(), config_hash(), CANDIDATES)
        })?;
        let wanted = if alone { 1 } else { MAX_EMBED_NOTICES };
        let mut batch = Vec::new();
        for revision in candidates {
            if batch.len() == wanted {
                break;
            }
            if self.memory().aside.contains_key(&revision) {
                continue;
            }
            let text = with_store(&self.core.store, |store| {
                store.classification_text(revision.0, revision.1)
            })?;
            if let Some((title, body)) = text {
                batch.push((
                    revision,
                    EmbedNotice {
                        title: cut(&title, TITLE_BYTES).to_owned(),
                        body: body.chars().take(BODY_CHARS).collect(),
                    },
                ));
            }
        }
        Ok(batch)
    }

    /// One batch: asks the shared embedding and stores what it answers.
    pub(super) async fn pass(&self) -> Pause {
        let mut batch = match self.batch() {
            Ok(batch) => batch,
            Err(error) => {
                eprintln!("분류: 공지를 읽지 못했습니다: {error}");
                return Pause::Until(LOOK);
            }
        };
        let request = loop {
            let request = EmbedRequest {
                config_hash: config_hash().to_owned(),
                notices: batch.iter().map(|(_, notice)| notice.clone()).collect(),
            };
            let fits = request
                .to_body()
                .is_ok_and(|body| body.len() <= MAX_EMBED_REQUEST_BYTES);
            if fits || batch.len() <= 1 {
                break fits.then_some(request);
            }
            batch.pop();
        };
        if batch.is_empty() {
            return Pause::Until(LOOK);
        }
        let revisions: Vec<Revision> = batch.iter().map(|(revision, _)| *revision).collect();
        let Some(request) = request else {
            // Past the link's limit alone: never sent.
            self.set_aside(&revisions);
            return Pause::Now;
        };
        match self.relay.embed(request).await {
            Ok(EmbedAnswer::Embedded {
                model,
                config_hash: contract,
                notices,
            }) => self.embedded(&revisions, &model, &contract, notices),
            Ok(EmbedAnswer::Unavailable {
                reason,
                retry_after_ms,
            }) => self.unavailable(&revisions, reason, retry_after_ms),
            Err(RelayError::Unreachable | RelayError::Interrupted) => {
                self.say("link", "감독자에게 닿지 않아 잠시 뒤 다시 묻습니다");
                Pause::Firm(LINK_WAIT)
            }
        }
    }

    /// Stores the classes of `revisions`: a notice whose class does not
    /// store is set aside, so it is not asked again and again.
    fn embedded(
        &self,
        revisions: &[Revision],
        model: &str,
        contract: &str,
        notices: Vec<EmbeddedNotice>,
    ) -> Pause {
        let hex = model.len() == 64
            && model
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !hex || contract != config_hash() || notices.len() != revisions.len() {
            self.say("mismatched", "감독자의 답이 요청과 맞지 않습니다");
            return Pause::Until(LOOK);
        }
        let mut refused = Vec::new();
        let stored = with_store(&self.core.store, |store| {
            for (&(document_id, revision_id), notice) in revisions.iter().zip(&notices) {
                let saved = store
                    .ai_save_embedding(document_id, revision_id, model, &notice.vector)
                    .and_then(|()| {
                        store.server_save_classification(&ClassificationWrite {
                            document_id,
                            revision_id,
                            model_sha256: model,
                            config_hash: contract,
                            category: &notice.category,
                            score: notice.score,
                            margin: notice.margin,
                            low_confidence: notice.low_confidence,
                        })
                    });
                if saved.is_err() {
                    refused.push((document_id, revision_id));
                }
            }
            Ok(())
        });
        if let Err(error) = stored {
            eprintln!("분류: 결과를 저장하지 못했습니다: {error}");
            return Pause::Until(LOOK);
        }
        {
            let mut memory = self.memory();
            memory.model = Some(model.to_owned());
            memory.failed = None;
            memory.alone = false;
        }
        if !refused.is_empty() {
            eprintln!(
                "분류: 공지 {}개의 결과를 저장하지 못해 미뤄 둡니다",
                refused.len()
            );
            self.set_aside(&refused);
        }
        self.say("embedded", "분류했습니다");
        Pause::Now
    }

    fn unavailable(
        &self,
        revisions: &[Revision],
        reason: EmbedUnavailable,
        retry_after_ms: Option<u64>,
    ) -> Pause {
        match reason {
            EmbedUnavailable::NoEngine => {
                self.say("no_engine", "서버에 분류 엔진이 없어 분류하지 않습니다");
                Pause::Until(NO_ENGINE_WAIT)
            }
            EmbedUnavailable::NoModel => {
                self.say("no_model", "서버에 분류 모델이 없어 분류하지 않습니다");
                Pause::Until(NO_ENGINE_WAIT)
            }
            EmbedUnavailable::Busy => Pause::Firm(SHORT_WAIT),
            EmbedUnavailable::Stopping => Pause::Firm(LINK_WAIT),
            EmbedUnavailable::ConfigMismatch => {
                self.say(
                    "config_mismatch",
                    "서버의 분류 기준이 이 코어와 달라 분류하지 않습니다",
                );
                Pause::Until(MISMATCH_WAIT)
            }
            EmbedUnavailable::Failed | EmbedUnavailable::Invalid => {
                self.say("failed", "분류 엔진이 실패해 다시 묻습니다");
                self.failed(revisions);
                match retry_after_ms.map(Duration::from_millis) {
                    Some(wait) if !wait.is_zero() => Pause::Firm(wait),
                    _ => Pause::Now,
                }
            }
        }
    }

    /// A batch failed: the second time in a row it is split, and a notice
    /// that failed alone twice is set aside.
    fn failed(&self, revisions: &[Revision]) {
        let mut memory = self.memory();
        let again = memory.failed.as_deref() == Some(revisions);
        if !again {
            memory.failed = Some(revisions.to_vec());
            return;
        }
        memory.failed = None;
        if revisions.len() > 1 {
            memory.alone = true;
            return;
        }
        drop(memory);
        eprintln!("분류: 엔진을 거듭 멈추게 한 공지 하나를 미뤄 둡니다");
        self.set_aside(revisions);
    }

    fn set_aside(&self, revisions: &[Revision]) {
        let until = Instant::now() + ASIDE;
        let mut memory = self.memory();
        for revision in revisions {
            memory.aside.insert(*revision, until);
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
