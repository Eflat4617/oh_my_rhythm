//! The Android half of `files.rs` (PHASE6-PLAN §2.6): the bridge plugin's
//! Kotlin class (`BridgePlugin.kt` in the app's own module), registered and
//! driven from Rust like the notification plugin (`proactive/notifier_android.rs`).
//! Its JavaScript API is not used: no capability grants it. Every path it gets
//! is in the app's private cache under `rhythm-files/` (the folder the Kotlin
//! side names, which it checks again); its `FileProvider` shares only
//! `rhythm-files/view/`.
use crate::files::{
    mime_type, safe_name, view_refusal, within, FileImported, FileSaved, EXPORT, IMPORT, VIEW,
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
};
use tauri::{
    plugin::{Builder, PluginHandle, TauriPlugin},
    Wry,
};

/// The Kotlin class: the app module's namespace (`app/build.gradle.kts`),
/// which the `.validation` build keeps.
const PLUGIN_IDENTIFIER: &str = "io.github.eflat4617.ohmyrhythm";
const PLUGIN_CLASS: &str = "BridgePlugin";

const UNAVAILABLE: &str =
    "휴대폰 앱이 Android 문서 고르기를 열지 못했습니다. 앱을 다시 열어 주세요.";
const BUSY: &str = "다른 파일 고르기가 열려 있습니다. 그 창을 닫은 뒤 다시 시도해 주세요.";
const EXPORT_FAILED: &str =
    "고른 위치에 파일을 저장하지 못했습니다. 저장 위치와 여유 공간을 확인해 주세요.";
const IMPORT_FAILED: &str = "고른 파일을 앱으로 가져오지 못했습니다. 다시 골라 주세요.";
const IMPORT_SPACE: &str =
    "고른 파일을 앱으로 가져올 여유 공간이 없습니다. 기기의 저장 공간을 확보해 주세요.";
const VIEW_FAILED: &str = "첨부 자료를 다른 앱으로 열지 못했습니다. 기기에 저장한 뒤 열어 주세요.";
const CACHE_FAILED: &str = "앱의 임시 폴더를 준비하지 못했습니다.";
const OPEN_URL_FAILED: &str = "기본 브라우저에서 외부 링크를 열지 못했습니다.";

static BRIDGE: OnceLock<PluginHandle<Wry>> = OnceLock::new();
/// `rhythm-files/` in the app's private cache, as the Kotlin side has it.
/// (Tauri's `cache_dir` is the external cache, which a backup must not
/// pass through.)
static CACHE_ROOT: OnceLock<PathBuf> = OnceLock::new();
/// The activity has one launcher for results, so one picker at a time: a
/// second would take over the first's answer and leave it waiting forever.
static PICKER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// The plugin that registers the Kotlin class and clears what an earlier
/// process left in the cache. A class that does not load leaves the bridge
/// unavailable ([`available`]) instead of stopping the app.
pub(crate) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("rhythm-bridge")
        .setup(|_app, api| {
            #[derive(Deserialize)]
            struct Folder {
                path: PathBuf,
            }
            let ready = api
                .register_android_plugin(PLUGIN_IDENTIFIER, PLUGIN_CLASS)
                .map_err(|error| error.to_string())
                .and_then(|handle| {
                    let folder = handle
                        .run_mobile_plugin::<Folder>("cacheFolder", ())
                        .map_err(|error| error.to_string())?;
                    Ok((handle, folder.path))
                });
            match ready {
                Ok((handle, root)) => {
                    // Exports not handed over, picked files not restored and
                    // attachments shown before: nothing in it outlives the
                    // process that made it.
                    let _ = fs::remove_dir_all(&root);
                    let _ = CACHE_ROOT.set(root);
                    let _ = BRIDGE.set(handle);
                }
                Err(error) => eprintln!("Android 문서 고르기를 준비하지 못했습니다: {error}"),
            }
            Ok(())
        })
        .build()
}

/// Whether the document picker can be used (`platform_capabilities`).
pub(crate) fn available() -> bool {
    BRIDGE.get().is_some()
}

/// The bridge's Kotlin class once it loaded, for its other commands (`background_android.rs`).
pub(crate) fn bridge() -> Option<&'static PluginHandle<Wry>> {
    BRIDGE.get()
}

fn cache_root() -> Result<PathBuf, String> {
    CACHE_ROOT
        .get()
        .cloned()
        .ok_or_else(|| UNAVAILABLE.to_owned())
}

/// A new empty folder `rhythm-files/<part>/<n>` for one file.
fn fresh_folder(part: &str) -> Result<PathBuf, String> {
    let folder = cache_root()?
        .join(part)
        .join(SEQUENCE.fetch_add(1, Ordering::Relaxed).to_string());
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).map_err(|_| CACHE_FAILED)?;
    Ok(folder)
}

/// Removes a file and the per-file folder [`fresh_folder`] made for it.
fn discard(path: &Path) {
    let _ = fs::remove_file(path);
    if let Some(folder) = path.parent() {
        let _ = fs::remove_dir(folder);
    }
}

/// The Kotlin side's answer, or its refusal's code (`"space"`, …).
enum Refused {
    Unavailable,
    Code(Option<String>),
}

async fn call<T: DeserializeOwned>(command: &str, payload: Value) -> Result<T, Refused> {
    let bridge = BRIDGE.get().ok_or(Refused::Unavailable)?;
    bridge
        .run_mobile_plugin_async::<T>(command, payload)
        .await
        .map_err(|error| {
            eprintln!("Android 문서 고르기({command}): {error}");
            match error {
                tauri::plugin::mobile::PluginInvokeError::InvokeRejected(response) => {
                    Refused::Code(response.code)
                }
                _ => Refused::Unavailable,
            }
        })
}

fn said(refused: Refused, failed: &'static str) -> String {
    match refused {
        Refused::Unavailable => UNAVAILABLE.into(),
        Refused::Code(_) => failed.into(),
    }
}

pub(crate) fn export_target(name: &str) -> Result<String, String> {
    let name = safe_name(name).ok_or("저장할 파일 이름이 올바르지 않습니다.")?;
    let path = fresh_folder(EXPORT)?.join(name);
    path.into_os_string()
        .into_string()
        .map_err(|_| CACHE_FAILED.to_owned())
}

#[derive(Deserialize)]
struct Created {
    saved: bool,
    name: Option<String>,
}

pub(crate) async fn export(path: &str) -> Result<FileSaved, String> {
    let folder = cache_root()?.join(EXPORT);
    let path = within(&folder, Path::new(path));
    let result = match &path {
        Ok(path) => hand_over(path).await,
        Err(error) => Err(error.clone()),
    };
    if let Ok(path) = path {
        discard(&path);
    }
    result
}

/// The document picker's "create" with `path`'s name, and the copy into it.
async fn hand_over(path: &Path) -> Result<FileSaved, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(CACHE_FAILED)?;
    let _picker = PICKER.try_lock().map_err(|_| BUSY)?;
    let created: Created = call(
        "createDocument",
        json!({ "path": path, "name": name, "mime": mime_type(name, None) }),
    )
    .await
    .map_err(|refused| said(refused, EXPORT_FAILED))?;
    Ok(FileSaved {
        saved: created.saved,
        name: created.saved.then_some(created.name).flatten(),
    })
}

#[derive(Deserialize)]
struct Opened {
    path: Option<String>,
    name: Option<String>,
    bytes: Option<u64>,
}

pub(crate) async fn import(kind: &str) -> Result<Option<FileImported>, String> {
    if kind != "backup" {
        return Err("가져올 수 있는 파일 종류가 아닙니다.".into());
    }
    let _picker = PICKER.try_lock().map_err(|_| BUSY)?;
    // One picked file at a time: the one before it is not needed any more.
    let imports = cache_root()?.join(IMPORT);
    let _ = fs::remove_dir_all(&imports);
    let folder = fresh_folder(IMPORT)?;
    let opened: Opened = call("openDocument", json!({ "directory": folder }))
        .await
        .map_err(|refused| match refused {
            Refused::Code(Some(code)) if code == "space" => IMPORT_SPACE.to_owned(),
            refused => said(refused, IMPORT_FAILED),
        })?;
    let Some(path) = opened.path else {
        let _ = fs::remove_dir(&folder);
        return Ok(None);
    };
    let path = within(&folder, Path::new(&path))?;
    let bytes = fs::metadata(&path).map_err(|_| IMPORT_FAILED)?.len();
    if opened.bytes.is_some_and(|said| said != bytes) {
        discard(&path);
        return Err(IMPORT_FAILED.into());
    }
    Ok(Some(FileImported {
        path: path
            .into_os_string()
            .into_string()
            .map_err(|_| CACHE_FAILED)?,
        name: opened
            .name
            .and_then(|name| safe_name(&name))
            .unwrap_or_else(|| "백업 파일".into()),
        bytes,
    }))
}

/// The attachment's verified bytes, written under a fresh folder of `part`
/// with its safe name; also the type it is handed over as.
async fn resource_copy(
    state: &crate::AppState,
    id: i64,
    part: &str,
    view: bool,
) -> Result<(PathBuf, &'static str), String> {
    let (resource, bytes) = {
        let _lease = state.operation_gate.shared().await?;
        crate::archive::sync::local_resource(&state.store, &state.data_root, id).await?
    };
    let name = safe_name(&resource.filename).unwrap_or_else(|| format!("attachment-{id}"));
    if view {
        if let Some(refusal) = view_refusal(&name, resource.mime.as_deref()) {
            return Err(refusal.into());
        }
    }
    let mime = mime_type(&name, resource.mime.as_deref());
    let path = fresh_folder(part)?.join(name);
    let written = path.clone();
    tokio::task::spawn_blocking(move || fs::write(&written, bytes))
        .await
        .map_err(|_| CACHE_FAILED)?
        .map_err(|_| {
            discard(&path);
            CACHE_FAILED
        })?;
    Ok((path, mime))
}

pub(crate) async fn view_resource(state: &crate::AppState, id: i64) -> Result<(), String> {
    let (path, mime) = resource_copy(state, id, VIEW, true).await?;
    // The copy stays while the other app may read it; the next start clears it.
    call::<Value>(
        "viewFile",
        json!({ "path": path, "mime": mime, "title": "첨부 자료를 열 앱" }),
    )
    .await
    .map_err(|refused| said(refused, VIEW_FAILED))?;
    Ok(())
}

pub(crate) async fn save_resource(state: &crate::AppState, id: i64) -> Result<FileSaved, String> {
    let (path, _) = resource_copy(state, id, EXPORT, false).await?;
    let result = hand_over(&path).await;
    discard(&path);
    result
}

/// An http(s) link in the browser (`archive_open_original`): opener's
/// `open_url` runs `xdg-open` and the like, which Android does not have.
pub(crate) async fn open_url(url: &str) -> Result<(), String> {
    call::<Value>("openUrl", json!({ "url": url }))
        .await
        .map_err(|refused| said(refused, OPEN_URL_FAILED))?;
    Ok(())
}
