//! The server's alerts (PHASE8-PLAN §2.1 "어디서 도는가", §2.6, B38): for an
//! account with a server, its core computes the alerts a device computes
//! (계산형 알림) and asks its supervisor to push them to the account's
//! registered phones (`Relay::notify`, the supervisor's `push_notify`):
//!
//! - new 사이버캠퍼스 course notices and their changes, from the same
//!   candidates and dedupe ledger a device reads (`proactive_candidates`),
//!   one digest per sensitivity with a device's words
//!   (`proactive::notification::digest_text`): each phone gets the digest
//!   its registered sensitivity admits, scored by the same personalization;
//! - new 과제·마감 items a fetch brought (none after the first fetch, which
//!   only archives what is there);
//! - 다시 맞추기 proposals its detection made, with a device's words;
//! - the day's overloaded week, with a device's words.
//!
//! Detection (D27) and the 과부하 주 check run here only for such an account:
//! its devices leave them to the server (two places detecting make
//! overlapping proposals). The account's switches are `server_settings`'s:
//! `replan_detection` runs detection, `server_alerts` sends the alerts at
//! all, and `overload_check` adds the overloaded week. What came while
//! `server_alerts` was off is not announced when it turns on.
//!
//! The core gives each notice its category, the sensitivities that admit
//! it, a target for a tap and a dedupe key; each phone's quiet hours, the
//! three-per-ten-minutes limit and the dedupe are the supervisor's (S8).
//! The core latches what the supervisor took, after it took it: a notice
//! the link lost is asked for again at the next pass, and the dedupe key
//! keeps a phone from getting it twice. Timed alerts (블록, 할 일) stay with
//! each device and the OS. No notice's words reach the log.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant as Monotonic};

use rhythm_device_sync::wire::{PushNotice, MAX_BODY_CHARS, MAX_TITLE_CHARS};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use super::{Notified, Relay};
use crate::archive::cybercampus::SOURCE_ID as CYBERCAMPUS_SOURCE;
use crate::archive::sync::{with_store, SharedStore};
use crate::device_sync::push::vocabulary as words;
use crate::proactive::words::{
    digest_text, eligible, overload_text, replan_text, DeliveryItem, CANDIDATE_LIMIT,
    DETECTION_INTERVAL,
};
use crate::storage::proactive::{NotificationSensitivity, ProactiveEventKey};
use crate::storage::server_alerts::{CourseTask, TaskKey};
use crate::storage::Store;

/// How often the core looks for something to announce when nothing woke
/// it (a fetch and a sync round wake it).
const LOOK: Duration = Duration::from_secs(60);
/// The most new 과제·마감 items kept waiting for the link.
const MAX_WAITING_TASKS: usize = 200;
/// The sensitivities a phone registers, each with its digest.
const SENSITIVITIES: [NotificationSensitivity; 3] = [
    NotificationSensitivity::Important,
    NotificationSensitivity::Interested,
    NotificationSensitivity::All,
];

/// Where a tap on a notice goes, for the phone's screen to read (C36):
/// `notice/<source>/<external id>`, the notice a device's copy shares.
pub(crate) fn notice_target(source: &str, external_id: &str) -> String {
    format!("notice/{source}/{external_id}")
}
/// `task/<course key>/<category>/<item id>`: the item on 과제·마감.
pub(crate) fn task_target(key: &TaskKey) -> String {
    format!("task/{}/{}/{}", key.0, key.1, key.2)
}
/// `replan/<proposal id>`: the proposal on 오늘.
pub(crate) fn replan_target(proposal: &str) -> String {
    format!("replan/{proposal}")
}
/// `overload/<YYYY-MM-DD>`: the week's Monday in the planner owner's zone.
pub(crate) fn overload_target(week_start: &str) -> String {
    format!("overload/{week_start}")
}

/// The core's alerts.
pub(super) struct Alerts {
    store: SharedStore,
    relay: Arc<dyn Relay>,
    wake: Notify,
    memory: Mutex<Memory>,
    /// The server's shared feed, when it keeps one (`serve --feed`, E1).
    feed: OnceLock<PathBuf>,
}

#[derive(Default)]
struct Memory {
    /// New 과제·마감 items a fetch brought, not yet taken by the supervisor.
    tasks: Vec<CourseTask>,
    /// When detection runs next; none while it is off.
    next_detection: Option<Monotonic>,
    /// The last problem logged, so a lasting one is logged once.
    said: Option<String>,
}

impl Alerts {
    pub(super) fn new(store: SharedStore, relay: Arc<dyn Relay>) -> Self {
        Self {
            store,
            relay,
            wake: Notify::new(),
            memory: Mutex::default(),
            feed: OnceLock::new(),
        }
    }

    /// Announces the new notices of the server's shared feed at `mirror`
    /// too (E1, `feed.rs`).
    pub(super) fn read_feed(&self, mirror: PathBuf) {
        let _ = self.feed.set(mirror);
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Something may be new: a pass runs now.
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    /// A fetch brought these new 과제·마감 items.
    pub(super) fn tasks_arrived(&self, tasks: Vec<CourseTask>) {
        if tasks.is_empty() {
            return;
        }
        let mut memory = self.memory();
        memory.tasks.extend(tasks);
        let over = memory.tasks.len().saturating_sub(MAX_WAITING_TASKS);
        memory.tasks.drain(..over);
        drop(memory);
        self.wake();
    }

    /// Passes until the core stops.
    pub(super) async fn run(self: Arc<Self>) {
        loop {
            if let Err(error) = self.pass().await {
                self.say(&error);
            }
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(LOOK) => {}
            }
        }
    }

    /// Logs a problem once while it lasts. Store failures are English or
    /// the app's own Korean, never a notice's words.
    fn say(&self, problem: &str) {
        let mut memory = self.memory();
        if memory.said.as_deref() != Some(problem) {
            memory.said = Some(problem.to_owned());
            drop(memory);
            eprintln!("서버 알림: {problem}");
        }
    }

    /// One pass: detection when due, then each kind of alert.
    pub(super) async fn pass(&self) -> Result<(), String> {
        let settings = with_store(&self.store, Store::server_settings)?;
        self.detect(Monotonic::now());
        if !settings.server_alerts {
            // Not news once the switch turns on: what came meanwhile.
            self.memory().tasks.clear();
            if let Some(mirror) = self.feed.get() {
                if let Err(error) = with_store(&self.store, |store| feed::follow(store, mirror)) {
                    self.say(&format!("공용 피드: {error}"));
                }
            }
            return with_store(&self.store, |store| {
                notice_digests(store).and_then(|(_, handled)| mark(store, &handled))
            });
        }
        self.notices().await?;
        if let Err(error) = self.feed_notices().await {
            // The shared feed's trouble holds back no other alert.
            self.say(&format!("공용 피드: {error}"));
        }
        self.tasks().await;
        self.replans().await?;
        self.overload().await
    }

    /// Runs 다시 맞추기 detection every five minutes while the account has
    /// it on (D27); turning it off forgets the schedule.
    fn detect(&self, now: Monotonic) {
        let allowed =
            with_store(&self.store, Store::server_replan_detection_allowed).unwrap_or(false);
        {
            let mut memory = self.memory();
            if !allowed {
                memory.next_detection = None;
                return;
            }
            if memory.next_detection.is_some_and(|next| now < next) {
                return;
            }
            memory.next_detection = now.checked_add(DETECTION_INTERVAL);
        }
        match with_store(&self.store, Store::server_detect_replans) {
            Ok(Some(run)) => {
                for (plan, code) in &run.failed {
                    eprintln!("다시 맞추기 감지를 건너뛴 계획 {plan}: {}", code.as_str());
                }
            }
            Ok(None) => {}
            Err(error) => self.say(&format!("다시 맞추기 감지 실패: {error}")),
        }
    }

    /// Asks the supervisor to send `notice`: `true` once it answered (took
    /// it, or refused it for good), `false` when the link did not answer.
    async fn send(&self, notice: PushNotice) -> bool {
        let category = notice.category.clone();
        match self.relay.notify(notice).await {
            Ok(Notified::Queued(_)) => true,
            Ok(Notified::Refused(status)) => {
                eprintln!("서버 알림: 감독자가 {category} 알림을 받지 않았습니다 ({status})");
                true
            }
            Err(_) => false,
        }
    }

    /// New course notices and their changes.
    async fn notices(&self) -> Result<(), String> {
        let (digests, handled) = with_store(&self.store, notice_digests)?;
        for digest in digests {
            if !self.send(digest).await {
                return Ok(());
            }
        }
        with_store(&self.store, |store| mark(store, &handled))
    }

    /// New notices of the server's shared feed (E1).
    async fn feed_notices(&self) -> Result<(), String> {
        let Some(mirror) = self.feed.get() else {
            return Ok(());
        };
        let Some(look) = with_store(&self.store, |store| feed::look(store, mirror))? else {
            return Ok(());
        };
        for digest in look.digests {
            if !self.send(digest).await {
                return Ok(());
            }
        }
        with_store(&self.store, |store| {
            if store.server_feed_cursor()? == Some(look.upto) {
                return Ok(());
            }
            store.server_feed_advance(look.upto)
        })
    }

    /// The new 과제·마감 items, one digest.
    async fn tasks(&self) {
        let waiting = self.memory().tasks.clone();
        let Some(digest) = task_digest(&waiting) else {
            return;
        };
        if self.send(digest).await {
            let mut memory = self.memory();
            let sent = waiting.len().min(memory.tasks.len());
            memory.tasks.drain(..sent);
        }
    }

    /// The 다시 맞추기 proposals detection made, one notice each.
    async fn replans(&self) -> Result<(), String> {
        let (now, due) = with_store(&self.store, |store| {
            let now = store.planner_now();
            Ok((now, store.server_due_replan_alerts(now)?))
        })?;
        for alert in due {
            let (title, body) = replan_text(&alert);
            let notice = PushNotice {
                category: words::REPLAN.to_owned(),
                title: clip(&title, MAX_TITLE_CHARS),
                body: clip(&body, MAX_BODY_CHARS),
                target: Some(replan_target(&alert.proposal_id)),
                dedupe: Some(format!("replan:{}", alert.proposal_id)),
                admits: None,
                expires_at_ms: Some(alert.expires_at.epoch_ms()),
            };
            if !self.send(notice).await {
                return Ok(());
            }
            with_store(&self.store, |store| {
                store.server_replan_alert_latch(&alert, now)
            })?;
        }
        Ok(())
    }

    /// The day's overloaded week.
    async fn overload(&self) -> Result<(), String> {
        let alert = with_store(&self.store, |store| {
            store.server_overload_check(store.planner_now())
        })?;
        let Some(alert) = alert else {
            return Ok(());
        };
        let (title, body) = overload_text(&alert);
        let week = alert.week_start.to_string();
        let notice = PushNotice {
            category: words::OVERLOAD.to_owned(),
            title: clip(&title, MAX_TITLE_CHARS),
            body: clip(&body, MAX_BODY_CHARS),
            target: Some(overload_target(&week)),
            dedupe: Some(format!("overload:{week}:{}", alert.level.as_str())),
            admits: None,
            expires_at_ms: None,
        };
        if self.send(notice).await {
            with_store(&self.store, |store| {
                store.server_overload_alert_latch(&alert)
            })?;
        }
        Ok(())
    }
}

/// The digests of the new notices and changes, one per category and
/// sensitivity that admits any, and every candidate they answer for
/// (inactive and unadmitted ones too: a device passes or suppresses those).
fn notice_digests(store: &Store) -> Result<(Vec<PushNotice>, Vec<ProactiveEventKey>), String> {
    let candidates = store.proactive_candidates(CANDIDATE_LIMIT)?;
    if candidates.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let ids: Vec<i64> = candidates.iter().map(|c| c.document_id).collect();
    let scores: HashMap<_, _> = store
        .personalization_notification_scores(&ids)?
        .into_iter()
        .map(|score| (score.document_id, score))
        .collect();
    let keys = store.server_document_keys(&ids)?;
    let mut handled = Vec::with_capacity(candidates.len());
    // (category, sensitivity) → items, in the candidates' order.
    let mut groups: Vec<((&'static str, NotificationSensitivity), Vec<DeliveryItem>)> = Vec::new();
    for candidate in candidates {
        handled.push(ProactiveEventKey {
            document_id: candidate.document_id,
            revision_id: candidate.revision_id,
            event_type: candidate.event_type,
        });
        let Some(score) = scores
            .get(&candidate.document_id)
            .filter(|_| candidate.source_active)
        else {
            continue;
        };
        let category = if candidate.source_id == CYBERCAMPUS_SOURCE {
            words::CYBERCAMPUS
        } else {
            words::NOTICE
        };
        let item = DeliveryItem {
            event_id: 0,
            document_id: candidate.document_id,
            revision_id: candidate.revision_id,
            source_id: candidate.source_id,
            source_name: candidate.source_name,
            kind: candidate.event_type,
            title: candidate.title,
            attempt_count: 0,
        };
        for sensitivity in SENSITIVITIES {
            if !eligible(sensitivity, score) {
                continue;
            }
            let group = (category, sensitivity);
            match groups.iter_mut().find(|(key, _)| *key == group) {
                Some((_, items)) => items.push(item.clone()),
                None => groups.push((group, vec![item.clone()])),
            }
        }
    }
    let mut digests = Vec::with_capacity(groups.len());
    for ((category, sensitivity), items) in groups {
        let Some((title, body)) = digest_text(&items) else {
            continue;
        };
        let first = &items[0];
        let identity: Vec<String> = items
            .iter()
            .map(|item| {
                format!(
                    "{}:{}:{}",
                    item.document_id,
                    item.revision_id,
                    item.kind.as_str()
                )
            })
            .collect();
        let word = words::sensitivity(sensitivity);
        digests.push(PushNotice {
            category: category.to_owned(),
            title: clip(&title, MAX_TITLE_CHARS),
            body: clip(&body, MAX_BODY_CHARS),
            target: keys
                .get(&first.document_id)
                .map(|(source, external)| notice_target(source, external)),
            dedupe: Some(format!("notice:{word}:{}", short_hash(&identity.join(";")))),
            admits: Some(vec![word.to_owned()]),
            expires_at_ms: None,
        });
    }
    Ok((digests, handled))
}

/// Records the candidates as handled in the dedupe ledger, so no pass
/// considers them again.
fn mark(store: &Store, handled: &[ProactiveEventKey]) -> Result<(), String> {
    for key in handled {
        store.proactive_pass_inactive(key)?;
    }
    Ok(())
}

/// One digest of new 과제·마감 items, as a device's notice digest reads:
/// `새 과제` and `과목 · 제목` for one, `새 과제·마감 N건` and `과목 · 제목 외
/// N건의 새 과제·마감이 있습니다.` for several. A tap opens the first.
fn task_digest(tasks: &[CourseTask]) -> Option<PushNotice> {
    let first = tasks.first()?;
    let (title, body) = if tasks.len() == 1 {
        (
            format!("새 {}", first.label),
            format!("{} · {}", first.course, first.title),
        )
    } else {
        (
            format!("새 과제·마감 {}건", tasks.len()),
            format!(
                "{} · {} 외 {}건의 새 과제·마감이 있습니다.",
                first.course,
                first.title,
                tasks.len() - 1
            ),
        )
    };
    let mut keys: Vec<String> = tasks.iter().map(|task| task_target(&task.key)).collect();
    keys.sort_unstable();
    Some(PushNotice {
        category: words::CYBERCAMPUS.to_owned(),
        title: clip(&title, MAX_TITLE_CHARS),
        body: clip(&body, MAX_BODY_CHARS),
        target: Some(task_target(&first.key)),
        dedupe: Some(format!("task:{}", short_hash(&keys.join(";")))),
        admits: None,
        expires_at_ms: None,
    })
}

/// The new 과제·마감 items since `before`; none after a first fetch
/// (`before` is `None`), which archives what is there.
pub(super) fn tasks_since(
    store: &Store,
    before: Option<&HashSet<TaskKey>>,
) -> Result<Vec<CourseTask>, String> {
    match before {
        Some(before) => store.server_tasks_since(before),
        None => Ok(Vec::new()),
    }
}

/// The first 32 hex digits of the SHA-256 of `text`: a dedupe key's part.
fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `text` cut to `limit` characters.
fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(limit.saturating_sub(1)).collect();
    clipped.push('…');
    clipped
}

mod feed;
#[cfg(test)]
mod tests;
