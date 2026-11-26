pub mod cybercampus;
pub mod model;
pub mod sync;
pub(crate) use rhythm_sources::{catalog, dates, parser, pdf, selector, tls, transport as network};
#[cfg(windows)]
mod windows_reveal;

#[cfg(feature = "app")]
use crate::AppState;
use base64::Engine;
use model::*;
pub use network::Client;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use sync::with_store;
#[cfg(feature = "app")]
use tauri::State;
#[cfg(feature = "app")]
use url::Url;

pub fn definitions() -> Vec<SourceDefinition> {
    catalog::definitions()
}
pub fn groups() -> Vec<SourceGroup> {
    catalog::groups()
}
/// Whether the app collects this source itself: only Cybercampus. Public
/// boards arrive through the feed (#177, #178).
pub(crate) fn app_collected(id: &str) -> bool {
    id == catalog::CYBERCAMPUS_SOURCE_ID
}
/// The sources an `archive_start` request may collect: every request names
/// only app-collected sources, and none means all of them.
fn collected_ids(ids: Option<Vec<String>>) -> Result<Vec<String>, String> {
    match ids {
        None => Ok(vec![catalog::CYBERCAMPUS_SOURCE_ID.to_string()]),
        Some(ids) if ids.iter().all(|id| app_collected(id)) => Ok(ids),
        Some(_) => Err(
            "학교 게시판 공지는 공지 피드로 받습니다. 공지 피드의 지금 받기를 눌러 주세요.".into(),
        ),
    }
}
pub fn client() -> Result<Client, String> {
    network::Client::new(concat!(
        "Rhythm/",
        env!("CARGO_PKG_VERSION"),
        " (local university notice archive)"
    ))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_sources(state: State<'_, AppState>) -> Result<Vec<SourceInfo>, String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.sources())
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_subscribe(
    state: State<'_, AppState>,
    id: String,
    subscribed: bool,
) -> Result<SubscribeResult, String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| {
        if !s.source_extension_enabled(&id)? {
            return Err("이 정보원의 확장 기능을 먼저 켜 주세요.".into());
        }
        s.subscribe(&id, subscribed)?;
        // Under the store lock, as job admission, so a running job and this
        // choice agree on whether it collects the source.
        if !subscribed {
            state.archive.cancel_source(&id);
        }
        Ok(SubscribeResult {
            sources: s.sources()?,
            groups: s.source_groups()?,
        })
    })
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_source_groups(state: State<'_, AppState>) -> Result<Vec<SourceGroup>, String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.source_groups())
}
/// Turns a settings group of public boards on or off.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_set_group(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<SubscribeResult, String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| {
        if !s.enabled(crate::extensions::NOTICES)? {
            return Err("이 정보원의 확장 기능을 먼저 켜 주세요.".into());
        }
        s.set_source_group(&id, enabled)?;
        Ok(SubscribeResult {
            sources: s.sources()?,
            groups: s.source_groups()?,
        })
    })
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_summary(state: State<'_, AppState>) -> Result<ArchiveSummary, String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.archive_summary())
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_query(
    state: State<'_, AppState>,
    query: ArchiveQuery,
) -> Result<ArchivePage, String> {
    let store = state.store.clone();
    let _lease = state.operation_gate.shared().await?;
    tauri::async_runtime::spawn_blocking(move || with_store(&store, |s| s.archive_query(&query)))
        .await
        .map_err(|_| "로컬 검색 작업을 완료하지 못했습니다.")?
}
/// Relevance-ordered search. When the local embedding model can embed the
/// query, notices with a similar meaning join the text matches; otherwise the
/// ranking is text-only. The query never leaves the device.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_ranked_query(
    state: State<'_, AppState>,
    query: ArchiveQuery,
) -> Result<ArchivePage, String> {
    let _lease = state.operation_gate.shared().await?;
    crate::storage::search_terms(&query.query)?;
    let semantic = state.classifier.query_vector(&state, &query.query).await;
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_store(&store, |s| {
            s.archive_ranked_query(
                &query,
                semantic
                    .as_ref()
                    .map(|(identity, vector)| (identity.as_str(), vector.as_slice())),
            )
        })
    })
    .await
    .map_err(|_| "로컬 검색 작업을 완료하지 못했습니다.")?
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_document(
    state: State<'_, AppState>,
    id: i64,
    revision_id: Option<i64>,
) -> Result<DocumentDetail, String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.document(id, revision_id))
}
/// Fetches the body of an opened feed notice from the school; the reader
/// shows the feed's excerpt meanwhile. Returns whether the school's text
/// differs from the revision the feed described.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_fetch_body(state: State<'_, AppState>, id: i64) -> Result<bool, String> {
    let _lease = state.operation_gate.shared().await?;
    state
        .archive
        .bodies
        .fetch(&state.store, &state.data_root, &state.network, id)
        .await
}
/// Downloads the images and attachments of an opened notice that were not
/// tried yet. The reader calls it once the body is here and reloads after.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_fetch_resources(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    // A course notice a Rhythm 계정's server fetched: its files come from
    // the server (`cybercampus/server.rs`).
    if cybercampus::server::Here::of(&state)
        .download_waiting(id, &std::sync::atomic::AtomicBool::new(false))
        .await?
    {
        return Ok(());
    }
    state
        .archive
        .bodies
        .resources(&state.store, &state.data_root, &state.network, id)
        .await
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_state(
    state: State<'_, AppState>,
    id: i64,
    is_read: Option<bool>,
    saved: Option<bool>,
) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.set_document_state(id, is_read, saved))
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_trash(state: State<'_, AppState>, ids: Vec<i64>) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.trash_documents(&ids))
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_restore(state: State<'_, AppState>, ids: Vec<i64>) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    with_store(&state.store, |s| s.restore_documents(&ids))
}
/// Permanently deletes the given trashed notices, or all of 휴지통 without `ids`.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_purge(
    state: State<'_, AppState>,
    ids: Option<Vec<i64>>,
) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    let orphaned = with_store(&state.store, |s| s.purge_trashed(ids.as_deref()))?;
    // The rows are gone, so a file left behind is only unused disk space.
    for path in orphaned {
        let _ = tokio::fs::remove_file(state.data_root.join(path)).await;
    }
    Ok(())
}
/// Moves old notices to 휴지통 at launch and then hourly while the app is open,
/// so a notice that crosses the chosen age moves without a sync or a settings
/// change. Sync jobs and saving settings also run it.
pub async fn run_auto_trash(core: Arc<crate::Core>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Acquire) {
        if let Ok(_lease) = core.operation_gate.shared().await {
            if let Err(error) = with_store(&core.store, |s| s.auto_trash_old()) {
                eprintln!("Archive: 오래된 공지를 휴지통으로 옮기지 못했습니다: {error}");
            }
        }
        tokio::time::sleep(AUTO_TRASH_WAKE).await;
    }
}
const AUTO_TRASH_WAKE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Extracts dates for notices archived before the dates table existed or by an
/// older extractor, once per launch. New and changed notices are extracted when
/// they are written. Batches release the store between them so commands and
/// sync are not held up.
pub async fn run_notice_dates(core: Arc<crate::Core>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Acquire) {
        let Ok(lease) = core.operation_gate.shared().await else {
            return;
        };
        match with_store(&core.store, |s| s.refresh_notice_dates(NOTICE_DATES_BATCH)) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) => {
                eprintln!("Archive: 공지 날짜를 정리하지 못했습니다: {error}");
                return;
            }
        }
        drop(lease);
        tokio::task::yield_now().await;
    }
}
const NOTICE_DATES_BATCH: i64 = 200;
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_start(
    state: State<'_, AppState>,
    source_ids: Option<Vec<String>>,
    mode: String,
) -> Result<SyncStatus, String> {
    let source_ids = collected_ids(source_ids)?;
    let lease = state.operation_gate.shared().await?;
    state
        .archive
        .start_tracked_admitted(
            state.store.clone(),
            state.data_root.clone(),
            Arc::new(cybercampus::client::Reqwest),
            Some(source_ids),
            mode,
            lease,
        )
        .map(|(status, _)| status)
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_cancel(state: State<'_, AppState>) -> Result<SyncStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    state.archive.cancel();
    state.archive.status()
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_status(state: State<'_, AppState>) -> Result<SyncStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    state.archive.status()
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_retry_resource(
    state: State<'_, AppState>,
    id: i64,
) -> Result<SyncStatus, String> {
    let lease = state.operation_gate.shared().await?;
    // A file of a course notice the account's server fetched comes from the
    // server, as opening the notice gets it.
    let resource = with_store(&state.store, |s| s.resource(id))?;
    if cybercampus::server::on_server(&resource) {
        let total = std::sync::atomic::AtomicU64::new(0);
        cybercampus::server::Here::of(&state)
            .download(
                &resource,
                &std::sync::atomic::AtomicBool::new(false),
                &total,
            )
            .await?;
        let mut status = state.archive.status()?;
        status.message = "서버에서 첨부 자료를 받았습니다.".into();
        return Ok(status);
    }
    state.archive.retry_admitted(
        state.store.clone(),
        state.data_root.clone(),
        state.network.clone(),
        id,
        lease,
    )
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_resource_image(state: State<'_, AppState>, id: i64) -> Result<String, String> {
    let _lease = state.operation_gate.shared().await?;
    let (_, bytes) = sync::local_resource(&state.store, &state.data_root, id).await?;
    // Released archives may label an inline raster as an attachment when both
    // roles shared its URL. Local integrity, size and raster bytes are the boundary.
    image_data_uri(&bytes)
}
fn image_data_uri(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > 10 * 1024 * 1024 {
        return Err("이 자료는 지원되는 로컬 이미지가 아닙니다.".into());
    }
    let mime = sync::image_mime(bytes).ok_or("안전한 로컬 이미지 형식이 아닙니다.")?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_reveal_resource(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    let (resource, _) = sync::local_resource(&state.store, &state.data_root, id).await?;
    // Reveal only an integrity-checked archive file; never execute/open its contents.
    #[cfg(windows)]
    {
        let path = windows_reveal::resource_path(
            &state.data_root,
            resource
                .local_path
                .as_deref()
                .ok_or("로컬 자료 경로가 없습니다.")?,
        )?;
        let root = state.data_root.clone();
        tokio::task::spawn_blocking(move || windows_reveal::reveal(&root, &path))
            .await
            .map_err(|_| {
                "저장 폴더를 열지 못했습니다. 데이터 저장 위치를 확인해 주세요.".to_string()
            })?
    }
    #[cfg(not(windows))]
    tauri_plugin_opener::reveal_item_in_dir(
        state
            .data_root
            .join(resource.local_path.ok_or("로컬 자료 경로가 없습니다.")?),
    )
    .map_err(|_| "저장 폴더를 열지 못했습니다. 데이터 저장 위치를 확인해 주세요.".into())
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn archive_open_original(url: String) -> Result<(), String> {
    let parsed = Url::parse(&url).map_err(|_| "외부 링크 주소가 올바르지 않습니다.")?;
    if !matches!(parsed.scheme(), "https" | "http")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || url.len() > 8192
    {
        return Err("HTTP 또는 HTTPS 외부 링크만 열 수 있습니다.".into());
    }
    // Android has no xdg-open: the browser opens through the bridge (`files_android.rs`).
    #[cfg(target_os = "android")]
    return crate::files_android::open_url(parsed.as_str()).await;
    #[cfg(not(target_os = "android"))]
    tauri_plugin_opener::open_url(parsed.as_str(), None::<&str>)
        .map_err(|_| "기본 브라우저에서 외부 링크를 열지 못했습니다.".into())
}

#[cfg(test)]
mod image_tests {
    use super::*;
    #[test]
    fn archive_start_collects_only_cybercampus() {
        assert_eq!(collected_ids(None).unwrap(), ["cybercampus"]);
        assert_eq!(
            collected_ids(Some(vec!["cybercampus".into()])).unwrap(),
            ["cybercampus"]
        );
        for ids in [
            vec!["sogang-academic".to_string()],
            vec!["cybercampus".into(), "computing-updates".into()],
        ] {
            assert!(collected_ids(Some(ids)).unwrap_err().contains("공지 피드"));
        }
    }
    #[test]
    fn verified_raster_images_do_not_depend_on_legacy_resource_role() {
        let png = b"\x89PNG\r\n\x1a\nlocal raster";
        assert!(image_data_uri(png)
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(image_data_uri(b"%PDF-document").is_err());
        assert!(image_data_uri(b"<svg onload=\"alert(1)\"></svg>").is_err());
        assert!(image_data_uri(&vec![0; 10 * 1024 * 1024 + 1]).is_err());
    }
}
