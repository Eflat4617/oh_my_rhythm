//! A tapped server push (PHASE8-PLAN §2.6; N5, B38, C36, F2a). Push's Kotlin
//! half shows the notification with its target (`notice/<source>/<external
//! id>`, `task/…`, `replan/…`, `overload/…`); a tap reaches the app through
//! the notification plugin (`push_android::opened`), also when it starts the
//! app, and the target waits here until the page takes it
//! ([`device_sync_push_opened`]): a push tapped while Rhythm was closed opens
//! the same place once the window is up, and one the page heard as an event
//! is not opened twice. A notice's target names the notice by its natural
//! key, which this device's copy shares; it opens the notice when this device
//! has it outside 휴지통.
use std::sync::{Mutex, PoisonError};

use serde::Serialize;

use crate::storage::Store;

/// The longest target a push carries (crates/device-sync's `PushPayload`).
#[cfg(any(target_os = "android", test))]
const MAX_TARGET_BYTES: usize = 512;

/// The last tapped push's target, until the page takes it.
#[derive(Default)]
pub(crate) struct Opened(Mutex<Option<String>>);

/// This app's: one profile per process.
pub(crate) static OPENED: Opened = Opened(Mutex::new(None));

impl Opened {
    /// A push was tapped: its target replaces any not taken yet.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn tapped(&self, target: &str) {
        if target.len() <= MAX_TARGET_BYTES {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(target.to_owned());
        }
    }

    /// The target not taken yet, once.
    pub(crate) fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Where a tapped push leads, for the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PushOpened {
    /// The push's target as it came.
    pub(crate) target: String,
    /// For a notice's target: the notice in this device's archive outside
    /// 휴지통, if it has it (받은 소식 opens it); none otherwise.
    pub(crate) document_id: Option<i64>,
}

/// What `target` leads to on this device.
pub(crate) fn resolve(store: &Store, target: String) -> Result<PushOpened, String> {
    let document_id = match target
        .strip_prefix("notice/")
        .and_then(|rest| rest.split_once('/'))
    {
        Some((source, external)) if !source.is_empty() && !external.is_empty() => {
            store.live_document_id(source, external)?
        }
        _ => None,
    };
    Ok(PushOpened {
        target,
        document_id,
    })
}

/// The tapped push's target not taken yet and where it leads; none when no
/// push was tapped since the page last asked.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_push_opened(
    state: tauri::State<'_, crate::AppState>,
) -> Result<Option<PushOpened>, String> {
    let _lease = state.operation_gate.shared().await?;
    let Some(target) = OPENED.take() else {
        return Ok(None);
    };
    crate::archive::sync::with_store(&state.store, |store| resolve(store, target)).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::model::{ArticleInput, SourceDefinition};

    fn notice(store: &Store, source: &str, external: &str) -> i64 {
        store
            .upsert_article(
                source,
                &ArticleInput {
                    external_id: external.into(),
                    canonical_url: "https://eclass.sogang.ac.kr/notice".into(),
                    title: "첫 수업 안내".into(),
                    author: None,
                    category: Some("자료구조".into()),
                    published_at: "2026-11-26".into(),
                    modified_at: None,
                    original: "{}".into(),
                    unsupported_body: false,
                    body_html: "<p>안내</p>".into(),
                    body_text: "안내".into(),
                    resources: vec![],
                    etag: None,
                    last_modified: None,
                },
                true,
            )
            .unwrap()
            .0
    }

    #[test]
    fn a_tapped_target_waits_once_for_the_page() {
        let opened = Opened::default();
        assert_eq!(opened.take(), None);
        opened.tapped("task/A2026/report/1");
        opened.tapped("replan/0193");
        assert_eq!(
            opened.take().as_deref(),
            Some("replan/0193"),
            "the last tap"
        );
        assert_eq!(opened.take(), None, "once");
        opened.tapped(&"x".repeat(MAX_TARGET_BYTES + 1));
        assert_eq!(opened.take(), None);
    }

    #[test]
    fn a_notices_target_finds_the_notice_here_outside_the_trash() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("db")).unwrap();
        store
            .catalog(&[SourceDefinition {
                id: "cybercampus".into(),
                name: "강의 공지".into(),
                organization: "서강대학교 · 사이버캠퍼스".into(),
                description: "강의 공지".into(),
                url: "https://eclass.sogang.ac.kr".into(),
                family: "cybercampus".into(),
                supported: true,
                group: None,
            }])
            .unwrap();
        let id = notice(&store, "cybercampus", "A2026B1234_77");
        let read = |target: &str| resolve(&store, target.to_owned()).unwrap();
        assert_eq!(
            read("notice/cybercampus/A2026B1234_77"),
            PushOpened {
                target: "notice/cybercampus/A2026B1234_77".into(),
                document_id: Some(id),
            }
        );
        for other in [
            "notice/cybercampus/A2026B1234_78",
            "notice/other/A2026B1234_77",
            "notice/cybercampus/",
            "notice//x",
            "task/A2026B1234/report/7",
            "overload/2026-11-30",
        ] {
            assert_eq!(read(other).document_id, None, "{other}");
        }
        store.trash_documents(&[id]).unwrap();
        assert_eq!(
            read("notice/cybercampus/A2026B1234_77").document_id,
            None,
            "not from 휴지통"
        );
    }
}
