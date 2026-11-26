use super::{classification, models};
#[cfg(feature = "app")]
use crate::storage::intelligence::AiClassification;
#[cfg(feature = "app")]
use crate::AppState;
use crate::{
    storage::intelligence::{AiModel, AiPreferences, SimilarNotice},
    Core,
};
use serde::Serialize;
#[cfg(desktop)]
use std::path::PathBuf;
use std::sync::atomic::Ordering;

const EXIT_ERROR: &str = "앱을 종료하고 있습니다.";
fn check_open(state: &Core) -> Result<(), String> {
    if state.maintenance_shutdown.load(Ordering::Acquire) {
        Err(EXIT_ERROR.into())
    } else {
        state.operation_gate.ensure_open()
    }
}

#[derive(Serialize)]
pub struct Snapshot {
    catalog: Vec<models::CatalogEntry>,
    models: Vec<AiModel>,
    preferences: AiPreferences,
    hardware: models::Hardware,
    model_storage: super::model_storage::Status,
    busy: bool,
    classification: classification::Status,
}
fn with_store<T>(
    state: &Core,
    f: impl FnOnce(&crate::storage::Store) -> Result<T, String>,
) -> Result<T, String> {
    let store = state
        .store
        .lock()
        .map_err(|_| "저장소에 접근할 수 없습니다.")?;
    f(&store).map_err(crate::storage_error)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_snapshot(state: tauri::State<'_, AppState>) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let (models, preferences) = with_store(&state, |s| Ok((s.ai_models()?, s.ai_preferences()?)))?;
    let initial_hardware = state.hardware.clone();
    let root = state.data_root.clone();
    let directory = preferences.model_directory.clone();
    let (hardware, model_storage) = tokio::task::spawn_blocking(move || {
        (
            models::refresh_disk_space(initial_hardware, &root),
            super::model_storage::status(&root, directory.as_deref()),
        )
    })
    .await
    .map_err(|_| "저장 공간 정보를 확인하지 못했습니다.")?;
    Ok(Snapshot {
        catalog: models::catalog(),
        models,
        preferences,
        hardware,
        model_storage,
        busy: state.models.busy(),
        classification: state.classifier.status(),
    })
}

fn check_storage_change(state: &Core) -> Result<(), String> {
    check_open(state)?;
    if state.models.busy() {
        return Err("진행 중인 모델 설치를 완료하거나 취소한 뒤 설치 폴더를 변경해 주세요.".into());
    }
    Ok(())
}

#[cfg(desktop)]
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_choose_model_directory(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let _lease = state.operation_gate.shared().await?;
    let _gate = state.ai_gate.lock().await;
    check_storage_change(&state)?;
    let initial = with_store(&state, |s| Ok(s.ai_preferences()?.model_directory))?
        .map(PathBuf::from)
        .unwrap_or_else(|| state.data_root.clone());
    let selected = tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("AI 모델 설치 폴더 선택")
            .set_directory(initial)
            .blocking_pick_folder()
    })
    .await
    .map_err(|_| "폴더 선택 창을 열지 못했습니다.")?;
    let Some(selected) = selected else {
        return Ok(false);
    };
    check_storage_change(&state)?;
    let path = selected
        .into_path()
        .map_err(|_| "선택한 폴더 경로를 읽지 못했습니다.")?;
    let directory =
        tokio::task::spawn_blocking(move || super::model_storage::prepare_selection(&path))
            .await
            .map_err(|_| "설치 폴더를 확인하지 못했습니다.")??;
    check_storage_change(&state)?;
    with_store(&state, |s| s.ai_save_model_directory(Some(&directory)))?;
    Ok(true)
}

/// The dialog plugin has no folder picker on a phone, and the phone app runs no
/// local model (PHASE6-PLAN §2.3).
#[cfg(mobile)]
#[cfg_attr(feature = "app", tauri::command)]
pub async fn ai_choose_model_directory() -> Result<bool, String> {
    Err(crate::platform_support::LOCAL_AI_UNSUPPORTED.into())
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_reset_model_directory(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    let _gate = state.ai_gate.lock().await;
    check_storage_change(&state)?;
    with_store(&state, |s| s.ai_save_model_directory(None))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_install(
    state: tauri::State<'_, AppState>,
    catalog_id: String,
) -> Result<(), String> {
    // Linux runs the bundled CPU build once it is there and starts (DECISIONS
    // D81): no model download before that.
    #[cfg(target_os = "linux")]
    tokio::task::spawn_blocking(super::runtime_linux::check)
        .await
        .map_err(|_| crate::platform_support::LOCAL_AI_UNSUPPORTED.to_string())??;
    // No bundled llama.cpp build could run the model on the phone.
    #[cfg(not(target_os = "linux"))]
    if !crate::platform_support::NATIVE_FEATURES {
        return Err(crate::platform_support::LOCAL_AI_UNSUPPORTED.into());
    }
    let lease = state.operation_gate.shared().await?;
    let _gate = state.ai_gate.lock().await;
    check_open(&state)?;
    state.models.start_admitted(
        state.store.clone(),
        state.data_root.clone(),
        catalog_id,
        lease,
    )
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_cancel_download(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    state.models.cancel();
    Ok(())
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_remove(
    state: tauri::State<'_, AppState>,
    id: String,
    confirmed: bool,
    keep_files: Option<bool>,
) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    if !confirmed {
        return Err("모델 삭제를 확인해 주세요.".into());
    }
    let _gate = state.ai_gate.lock().await;
    check_open(&state)?;
    if state.models.busy() {
        return Err("진행 중인 모델 설치를 먼저 취소하거나 완료해 주세요.".into());
    }
    let kind = with_store(&state, |s| Ok(s.ai_model(&id)?.map(|model| model.kind)))?;
    let _classifier_paused = if kind.as_deref() == Some("embedding") {
        // Windows cannot unlink a file mapped by the embedding process. Hold
        // classification paused until inventory and file removal finish.
        let guard = state.classifier.quiesce().await;
        state.classifier.stop_worker().await?;
        Some(guard)
    } else {
        None
    };
    with_store(&state, |s| {
        let mut preferences = s.ai_preferences()?;
        if preferences.embedding_model_id.as_deref() == Some(&id) {
            preferences.embedding_model_id = None;
            s.ai_save_preferences(&preferences)?;
        }
        Ok(())
    })?;
    models::remove_with_policy(
        state.store.clone(),
        state.data_root.clone(),
        id,
        confirmed,
        keep_files.unwrap_or(false),
    )
    .await
}
/// The only command that changes automatic classification. It quiesces the
/// running batch so the saved preference and the worker cannot disagree.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_classification_preferences(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    let _gate = state.ai_gate.lock().await;
    check_open(&state)?;
    let _paused = state.classifier.quiesce().await;
    let result = with_store(&state, |store| {
        let mut preferences = store.ai_preferences()?;
        preferences.classification_enabled = enabled;
        store.ai_save_preferences(&preferences)
    });
    state.classifier.invalidate();
    result
}

/// SHA-256 of the selected, installed embedding model. Turning automatic
/// classification off keeps existing rows visible, so the switch is not checked.
fn embedding_model_sha(state: &Core) -> Result<Option<String>, String> {
    with_store(state, |store| store.ai_embedding_model_sha())
}

/// SHA-256 of the model whose classes the archive shows: the installed local
/// model's, or the account's server's on a device without one
/// (`Store::ai_classification_model_sha`).
#[cfg(feature = "app")]
fn classification_model_sha(state: &Core) -> Result<Option<String>, String> {
    with_store(state, |store| store.ai_classification_model_sha())
}

/// Latest-revision classifications for the visible page: the feed's, plus the
/// local model's for other notices while one is installed (on a device
/// without one, its account's server's: `classification_model_sha`).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_classifications(
    state: tauri::State<'_, AppState>,
    document_ids: Vec<i64>,
) -> Result<Vec<AiClassification>, String> {
    if document_ids.len() > 200 || document_ids.iter().any(|id| *id <= 0) {
        return Err("분류 조회 범위를 확인해 주세요.".into());
    }
    let sha = classification_model_sha(&state)?;
    with_store(&state, |store| {
        store.ai_classifications_for_documents(
            &document_ids,
            sha.as_deref()
                .map(|sha| (sha, classification::config_hash())),
        )
    })
}

/// Revision-scoped classification for the reader. Older revisions without a
/// stored row return `None`; they are classified only through the latest-revision
/// background pass.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_classification(
    state: tauri::State<'_, AppState>,
    document_id: i64,
    revision_id: i64,
) -> Result<Option<AiClassification>, String> {
    if document_id <= 0 || revision_id <= 0 {
        return Err("분류 조회 식별자가 올바르지 않습니다.".into());
    }
    let sha = classification_model_sha(&state)?;
    with_store(&state, |store| {
        store.ai_classification(
            document_id,
            revision_id,
            sha.as_deref()
                .map(|sha| (sha, classification::config_hash())),
        )
    })
}

/// Similar notices for the reader, from stored vectors only (no model call):
/// the feed's, plus the local model's while one is installed.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_similar_notices(
    state: tauri::State<'_, AppState>,
    document_id: i64,
) -> Result<Vec<SimilarNotice>, String> {
    if document_id <= 0 {
        return Err("비슷한 공지 조회 식별자가 올바르지 않습니다.".into());
    }
    let sha = embedding_model_sha(&state)?;
    with_store(&state, |store| {
        Ok(store
            .ai_similar_notices(&[document_id], sha.as_deref(), 5)?
            .pop()
            .map(|(_, similar)| similar)
            .unwrap_or_default())
    })
}

/// Likely cross-posts of each visible notice, for grouping list rows. Only
/// documents with at least one duplicate are returned.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn ai_duplicate_notices(
    state: tauri::State<'_, AppState>,
    document_ids: Vec<i64>,
) -> Result<Vec<DuplicateNotices>, String> {
    if document_ids.len() > 200 || document_ids.iter().any(|id| *id <= 0) {
        return Err("비슷한 공지 조회 범위를 확인해 주세요.".into());
    }
    let sha = embedding_model_sha(&state)?;
    with_store(&state, |store| {
        Ok(store
            .ai_similar_notices(&document_ids, sha.as_deref(), 1)?
            .into_iter()
            .filter_map(|(document_id, similar)| {
                let duplicates = similar
                    .into_iter()
                    .filter(|notice| notice.duplicate)
                    .collect::<Vec<_>>();
                (!duplicates.is_empty()).then_some(DuplicateNotices {
                    document_id,
                    duplicates,
                })
            })
            .collect())
    })
}

#[derive(Serialize)]
pub struct DuplicateNotices {
    document_id: i64,
    duplicates: Vec<SimilarNotice>,
}
