use crate::host::SharedHost;
use crate::storage::{
    proactive::{NotificationSensitivity, ProactiveEvent, ProactiveEventKind, ProactiveSettings},
    Store,
};
use serde::Serialize;

pub(crate) const CANDIDATE_LIMIT: usize = 100;

pub const RATE_LIMIT: u32 = 3;
pub const RATE_WINDOW_SECS: u64 = 600;

#[derive(Clone, Debug, Serialize)]
pub struct NotificationActivation {
    pub event_id: i64,
    pub document_id: i64,
    pub revision_id: i64,
    pub attempt_count: u32,
    pub event_ids: Vec<i64>,
    pub event_attempts: Vec<(i64, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeliveryItem {
    pub event_id: i64,
    pub document_id: i64,
    pub revision_id: i64,
    pub source_id: String,
    pub source_name: String,
    pub kind: ProactiveEventKind,
    pub title: String,
    pub attempt_count: u32,
}

pub(crate) fn eligible(
    sensitivity: NotificationSensitivity,
    score: &crate::storage::personalization::PersonalizationNotificationScore,
) -> bool {
    if score.negative_feedback || !score.negative_interest_matches.is_empty() {
        return false;
    }
    match sensitivity {
        NotificationSensitivity::Important => score.has_preferences && score.score >= 18,
        NotificationSensitivity::Interested => score.explicit_interest_match,
        NotificationSensitivity::All => true,
    }
}

/// Why a candidate must be suppressed instead of delivered, or `None` when it
/// is eligible.
pub(super) fn suppression_reason(
    source_active: bool,
    sensitivity: NotificationSensitivity,
    score: Option<&crate::storage::personalization::PersonalizationNotificationScore>,
) -> Option<String> {
    if !source_active {
        return Some("정보원 구독 또는 확장 기능이 꺼져 있습니다.".to_string());
    }
    if score.is_some_and(|score| eligible(sensitivity, score)) {
        return None;
    }
    Some(
        score
            .map(|score| score.reasons.join(", "))
            .filter(|reason| !reason.is_empty())
            .unwrap_or_else(|| "현재 알림 기준에 맞지 않습니다.".into()),
    )
}

/// Read and score revisions without claiming them. A policy or quiet-hours
/// rejection must not consume the persistent dedupe identity.
#[cfg(test)]
pub(super) fn consider_candidates(
    store: &Store,
    settings: &ProactiveSettings,
) -> Result<Vec<DeliveryItem>, String> {
    consider_candidates_with(store, settings, ServerPushes::default())
}

/// What the account's server pushes this phone in its place (PHASE8-PLAN
/// §2.6; B38, E1): nothing on a desktop, on a phone without push, or without
/// a Rhythm 계정.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ServerPushes {
    /// Its new 사이버캠퍼스 notices (B38).
    pub(super) cybercampus: bool,
    /// The feed's new notices (E1).
    pub(super) feed: FeedNotices,
}

/// Who announces the feed's new notices to this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FeedNotices {
    /// This device, from its own mirror.
    #[default]
    Here,
    /// The account's server, from its shared feed: they are passed here.
    Server,
    /// Not known yet: a phone that takes the server's pushes before its
    /// first round heard whether the server sends them. They wait, neither
    /// shown nor passed, so none comes twice and none is lost.
    Unheard,
}

/// As [`consider_candidates`]; what the account's server pushes this phone
/// (`server`: its 사이버캠퍼스 notices, B38, and the feed's, E1) is passed here
/// like an inactive source's: never shown, never later.
pub(super) fn consider_candidates_with(
    store: &Store,
    settings: &ProactiveSettings,
    server: ServerPushes,
) -> Result<Vec<DeliveryItem>, String> {
    if !settings.notifications_enabled {
        return Ok(Vec::new());
    }
    let candidates = store.proactive_candidates(CANDIDATE_LIMIT)?;
    let ids = candidates
        .iter()
        .map(|candidate| candidate.document_id)
        .collect::<Vec<_>>();
    let scores = store.personalization_notification_scores(&ids)?;
    let score_by_id = scores
        .into_iter()
        .map(|score| (score.document_id, score))
        .collect::<std::collections::HashMap<_, _>>();
    let mut eligible_candidates = Vec::new();
    for candidate in candidates {
        // Public boards come only through the feed (#178).
        let from_feed = candidate.source_id != crate::archive::cybercampus::SOURCE_ID;
        if from_feed && server.feed == FeedNotices::Unheard {
            continue;
        }
        if !candidate.source_active
            || (server.cybercampus && !from_feed)
            || (server.feed == FeedNotices::Server && from_feed)
        {
            store.proactive_pass_inactive(&crate::storage::proactive::ProactiveEventKey {
                document_id: candidate.document_id,
                revision_id: candidate.revision_id,
                event_type: candidate.event_type,
            })?;
            continue;
        }
        let score = score_by_id.get(&candidate.document_id);
        let reason = suppression_reason(
            candidate.source_active,
            settings.notification_sensitivity,
            score,
        );
        if let Some(reason) = reason {
            if let crate::storage::proactive::ProactiveClaim::Claimed {
                event_id,
                attempt_count,
            } = store.proactive_claim_event(&crate::storage::proactive::ProactiveEventKey {
                document_id: candidate.document_id,
                revision_id: candidate.revision_id,
                event_type: candidate.event_type,
            })? {
                store.proactive_suppress_event(event_id, Some(attempt_count), Some(&reason))?;
            }
        } else {
            eligible_candidates.push(DeliveryItem {
                event_id: 0,
                document_id: candidate.document_id,
                revision_id: candidate.revision_id,
                source_id: candidate.source_id,
                source_name: candidate.source_name,
                kind: candidate.event_type,
                title: candidate.title,
                attempt_count: 0,
            });
        }
    }
    Ok(eligible_candidates)
}

pub(super) fn due_events(store: &Store) -> Result<Vec<ProactiveEvent>, String> {
    store.proactive_due_events(CANDIDATE_LIMIT)
}

pub(super) fn local_quiet(store: &Store, settings: &ProactiveSettings) -> Result<bool, String> {
    Ok(settings
        .quiet_hours
        .contains(store.proactive_local_minutes()?))
}

pub(crate) fn digest_text(items: &[DeliveryItem]) -> Option<(String, String)> {
    let first = items.first()?;
    let title = if items.len() == 1 {
        "새 소식이 도착했습니다".to_string()
    } else {
        format!("새 소식 {}건", items.len())
    };
    let body = if items.len() == 1 {
        format!("{} · {}", first.source_name, first.title)
    } else {
        format!(
            "{} · {} 외 {}건의 새 소식이 있습니다.",
            first.source_name,
            first.title,
            items.len() - 1
        )
    };
    Some((title, body))
}

#[cfg(any(
    target_os = "macos",
    target_os = "android",
    all(target_os = "linux", feature = "app"),
    test
))]
pub(super) fn activation_for_items(items: &[DeliveryItem]) -> Option<NotificationActivation> {
    let first = items.first()?;
    Some(NotificationActivation {
        event_id: first.event_id,
        document_id: first.document_id,
        revision_id: first.revision_id,
        attempt_count: first.attempt_count,
        event_ids: items.iter().map(|item| item.event_id).collect(),
        event_attempts: items
            .iter()
            .map(|item| (item.event_id, item.attempt_count))
            .collect(),
    })
}

#[cfg(target_os = "macos")]
pub(super) async fn show_digest(
    app: &SharedHost,
    items: &[DeliveryItem],
) -> Result<Option<mac_usernotifications::NotificationHandle>, String> {
    use std::time::Duration;
    let Some((title, body)) = digest_text(items) else {
        return Ok(None);
    };
    let _ = app;
    // The crate closes the delivered alert when this elapses and resolves the
    // response as `Expired`. Thirty minutes keeps the notice visible while the
    // user is away without leaving a response task pending indefinitely.
    mac_usernotifications::Notification::new()
        .title(title)
        .message(body)
        .timeout(Duration::from_secs(1_800))
        .send()
        .await
        .map(Some)
        .map_err(|error| error.to_string())
}
pub(super) fn emit_activation(app: &SharedHost, activation: NotificationActivation) {
    let _ = app.emit("proactive://notification-clicked", activation);
}
