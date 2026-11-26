//! Files in and out of the phone app (PHASE6-PLAN §2.6, DECISIONS D62).
//!
//! Rust reads and writes only paths in the app's own folders. On Android a
//! file leaves the app through the document picker's "create" (the bridge
//! copies a file Rust made in the cache to the place the person picked) and
//! comes in through its "open" (the bridge copies the picked document into the
//! cache, and Rust reads that copy). No file content crosses the IPC, and the
//! backup, restore and `.ics` commands keep their path arguments. An
//! attachment opens through a `FileProvider` URI in the app the person picks,
//! never in an installer or as anything that runs. The bridge's Kotlin half is
//! `gen/android/app/src/main/java/io/github/eflat4617/ohmyrhythm/BridgePlugin.kt`,
//! driven by `files_android.rs`. The desktop picks files with the dialog
//! plugin as before, and these commands refuse there.
use serde::Serialize;
#[cfg(any(target_os = "android", test))]
use std::{
    fs,
    path::{Path, PathBuf},
};

/// What the commands answer on the desktop, which has file dialogs instead.
#[cfg(not(target_os = "android"))]
const DESKTOP: &str =
    "휴대폰 앱에서만 쓰는 기능입니다. 데스크톱 앱은 파일 대화상자로 저장 위치와 파일을 고릅니다.";

/// A file handed to the document picker's "create": whether the person picked
/// a place (false when they backed out) and the name the document got there.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct FileSaved {
    pub saved: bool,
    pub name: Option<String>,
}

/// A document picked with the document picker's "open", copied into the
/// app's cache for `backup_inspect` and `backup_restore`.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct FileImported {
    pub path: String,
    pub name: String,
    pub bytes: u64,
}

/// A fresh path in the cache for a file the app is about to write and then
/// hand to [`files_export`] (a backup, the `.ics` file), named `name`.
#[cfg_attr(feature = "app", tauri::command)]
pub async fn files_export_target(name: String) -> Result<String, String> {
    #[cfg(target_os = "android")]
    return crate::files_android::export_target(&name);
    #[cfg(not(target_os = "android"))]
    {
        let _ = name;
        Err(DESKTOP.into())
    }
}

/// Saves a file made at a [`files_export_target`] path where the person
/// picks, then removes it from the cache whatever happened.
#[cfg_attr(feature = "app", tauri::command)]
pub async fn files_export(path: String) -> Result<FileSaved, String> {
    #[cfg(target_os = "android")]
    return crate::files_android::export(&path).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = path;
        Err(DESKTOP.into())
    }
}

/// Lets the person pick a document of `kind` (only `"backup"`) and copies
/// it into the cache; `None` when they closed the picker.
#[cfg_attr(feature = "app", tauri::command)]
pub async fn files_import(kind: String) -> Result<Option<FileImported>, String> {
    #[cfg(target_os = "android")]
    return crate::files_android::import(&kind).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = kind;
        Err(DESKTOP.into())
    }
}

/// Opens a downloaded attachment in the app the person picks. Installers and
/// formats that run are refused ([`view_refusal`]); they can be saved.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn files_view_resource(
    state: tauri::State<'_, crate::AppState>,
    id: i64,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    return crate::files_android::view_resource(&state, id).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (state, id);
        Err(DESKTOP.into())
    }
}

/// Saves a downloaded attachment where the person picks.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn files_save_resource(
    state: tauri::State<'_, crate::AppState>,
    id: i64,
) -> Result<FileSaved, String> {
    #[cfg(target_os = "android")]
    return crate::files_android::save_resource(&state, id).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (state, id);
        Err(DESKTOP.into())
    }
}

// ---- What the bridge's callers decide, tested on the host ----

/// The folder the bridge works in, `rhythm-files/` in the app's private cache
/// (`BridgePlugin.kt` names it), and its parts: files on their way out,
/// picked files on their way in, and attachments shown in another app.
#[cfg(test)]
const ROOT: &str = "rhythm-files";
#[cfg(any(target_os = "android", test))]
pub(crate) const EXPORT: &str = "export";
#[cfg(any(target_os = "android", test))]
pub(crate) const IMPORT: &str = "import";
#[cfg(any(target_os = "android", test))]
pub(crate) const VIEW: &str = "view";

/// The longest file name the bridge writes or suggests, in bytes (ext4 and
/// f2fs allow 255; Korean names take three bytes a character).
#[cfg(any(target_os = "android", test))]
const MAX_NAME_BYTES: usize = 180;
#[cfg(any(target_os = "android", test))]
const MAX_EXTENSION: usize = 16;

#[cfg(any(target_os = "android", test))]
pub(crate) const VIEW_REFUSED: &str =
    "설치 파일이나 실행되는 형식의 파일은 휴대폰에서 열지 않습니다. 기기에 저장한 뒤 확인해 주세요.";

/// A file name that is safe as one path component and as the picker's
/// suggestion: no separators or control characters, no leading or trailing
/// dots and spaces, at most [`MAX_NAME_BYTES`] with the extension kept.
/// `None` when nothing is left.
#[cfg(any(target_os = "android", test))]
pub(crate) fn safe_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.len() <= MAX_NAME_BYTES {
        return Some(cleaned.to_owned());
    }
    let cut = |text: &str, bytes: usize| -> String {
        let mut end = bytes.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].trim_end().to_owned()
    };
    match cleaned.rsplit_once('.') {
        Some((stem, extension))
            if !stem.is_empty()
                && !extension.is_empty()
                && extension.chars().count() <= MAX_EXTENSION =>
        {
            let stem = cut(stem, MAX_NAME_BYTES - extension.len() - 1);
            Some(format!("{stem}.{extension}"))
        }
        _ => Some(cut(cleaned, MAX_NAME_BYTES)),
    }
}

/// The lowercase extension of `name`, if it has one after a non-empty stem.
#[cfg(any(target_os = "android", test))]
fn extension(name: &str) -> Option<String> {
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && !extension.is_empty()).then(|| extension.to_ascii_lowercase())
}

/// The types an attachment or export is handed over as, by extension. The
/// server's `Content-Type` is not trusted for this; an unknown extension
/// takes the stored type only when it is one of these.
#[cfg(any(target_os = "android", test))]
const TYPES: &[(&str, &str)] = &[
    ("pdf", "application/pdf"),
    ("hwp", "application/x-hwp"),
    ("hwpx", "application/hwp+zip"),
    ("doc", "application/msword"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("xls", "application/vnd.ms-excel"),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("ppt", "application/vnd.ms-powerpoint"),
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("odp", "application/vnd.oasis.opendocument.presentation"),
    ("rtf", "application/rtf"),
    ("txt", "text/plain"),
    ("csv", "text/csv"),
    ("md", "text/markdown"),
    ("ics", "text/calendar"),
    ("zip", "application/zip"),
    ("7z", "application/x-7z-compressed"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("png", "image/png"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
    ("heic", "image/heic"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("wav", "audio/wav"),
    ("mp4", "video/mp4"),
    ("mov", "video/quicktime"),
];
#[cfg(any(target_os = "android", test))]
const UNKNOWN_TYPE: &str = "application/octet-stream";

/// The type `name` is handed over as: by its extension, else the stored type
/// when it is a known one, else `application/octet-stream` (a backup too).
#[cfg(any(target_os = "android", test))]
pub(crate) fn mime_type(name: &str, stored: Option<&str>) -> &'static str {
    if let Some(found) =
        extension(name).and_then(|extension| TYPES.iter().find(|(known, _)| *known == extension))
    {
        return found.1;
    }
    let stored = stored
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase());
    stored
        .and_then(|stored| TYPES.iter().find(|(_, known)| *known == stored))
        .map_or(UNKNOWN_TYPE, |found| found.1)
}

/// Extensions of installers, programs, scripts and documents a browser would
/// run (web pages, SVG, XML with its style sheets).
#[cfg(any(target_os = "android", test))]
const RUNNABLE_EXTENSIONS: &[&str] = &[
    "apk", "apks", "apkm", "xapk", "aab", "dex", "odex", "oat", "jar", "so", "elf", "bin", "exe",
    "dll", "msi", "msix", "appx", "com", "scr", "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse",
    "mjs", "wsf", "wsh", "hta", "lnk", "sh", "bash", "zsh", "csh", "py", "pyc", "pl", "rb", "php",
    "jsp", "asp", "aspx", "html", "htm", "xhtml", "shtml", "mht", "mhtml", "svg", "svgz", "xml",
    "xsl", "xslt", "swf",
];
#[cfg(any(target_os = "android", test))]
const RUNNABLE_TYPES: &[&str] = &[
    "application/vnd.android.package-archive",
    "application/java-archive",
    "application/x-executable",
    "application/x-sharedlib",
    "application/x-msdownload",
    "application/x-msdos-program",
    "application/x-sh",
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
    "application/javascript",
    "text/javascript",
    "application/xml",
    "text/xml",
];

/// Why an attachment is not opened in another app: an installer or a format
/// that runs, by its name's extension or by the type its server gave.
/// Saving it is still offered.
#[cfg(any(target_os = "android", test))]
pub(crate) fn view_refusal(name: &str, stored: Option<&str>) -> Option<&'static str> {
    let runnable_name =
        extension(name).is_some_and(|extension| RUNNABLE_EXTENSIONS.contains(&extension.as_str()));
    let runnable_type = stored
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| RUNNABLE_TYPES.contains(&value.trim().to_ascii_lowercase().as_str()));
    (runnable_name || runnable_type).then_some(VIEW_REFUSED)
}

/// `path` as a regular file inside `folder` (at any depth), canonical. A
/// link, a folder or anything outside is refused.
#[cfg(any(target_os = "android", test))]
pub(crate) fn within(folder: &Path, path: &Path) -> Result<PathBuf, String> {
    const OUTSIDE: &str = "앱이 만든 파일이 아닙니다.";
    let folder = folder.canonicalize().map_err(|_| OUTSIDE)?;
    let metadata = fs::symlink_metadata(path).map_err(|_| "파일을 찾지 못했습니다.")?;
    if !metadata.is_file() {
        return Err(OUTSIDE.into());
    }
    let path = path.canonicalize().map_err(|_| OUTSIDE)?;
    if path.starts_with(&folder) && path != folder {
        Ok(path)
    } else {
        Err(OUTSIDE.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_one_safe_component_that_keeps_its_extension() {
        assert_eq!(
            safe_name("Rhythm-backup.rhythm-backup").as_deref(),
            Some("Rhythm-backup.rhythm-backup")
        );
        assert_eq!(
            safe_name("2026학년도 공지.hwp").as_deref(),
            Some("2026학년도 공지.hwp")
        );
        assert_eq!(
            safe_name("../../etc/passwd").as_deref(),
            Some("_.._etc_passwd")
        );
        assert_eq!(safe_name("a\\b/c\nd.pdf").as_deref(), Some("a_b_c_d.pdf"));
        assert_eq!(safe_name("  .hidden.txt. ").as_deref(), Some("hidden.txt"));
        for empty in ["", " ", ".", "..", " . . "] {
            assert_eq!(safe_name(empty), None, "{empty:?}");
        }
        // Long Korean names stay under the byte limit on a character boundary.
        let long = format!("{}.pdf", "가".repeat(200));
        let short = safe_name(&long).unwrap();
        assert!(short.len() <= MAX_NAME_BYTES, "{}", short.len());
        assert!(short.ends_with("가.pdf"));
        let no_extension = "나".repeat(100);
        let cut = safe_name(&no_extension).unwrap();
        assert!(cut.len() <= MAX_NAME_BYTES && cut.chars().all(|c| c == '나'));
        // An overlong extension is not kept apart.
        let odd = format!("a.{}", "x".repeat(300));
        assert!(safe_name(&odd).unwrap().len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn types_come_from_the_extension_before_the_server() {
        assert_eq!(mime_type("공지.PDF", Some("text/html")), "application/pdf");
        assert_eq!(mime_type("붙임.hwp", None), "application/x-hwp");
        assert_eq!(mime_type("calendar.ics", None), "text/calendar");
        assert_eq!(
            mime_type("Rhythm.rhythm-backup", None),
            "application/octet-stream"
        );
        // No known extension: a known stored type, else octet-stream.
        assert_eq!(
            mime_type("download", Some("Application/PDF; charset=x")),
            "application/pdf"
        );
        assert_eq!(
            mime_type("download", Some("text/html")),
            "application/octet-stream"
        );
        assert_eq!(mime_type(".pdf", None), "application/octet-stream");
    }

    #[test]
    fn installers_and_runnable_formats_are_never_viewed() {
        for name in [
            "app.apk",
            "APP.APK",
            "game.xapk",
            "setup.exe",
            "run.sh",
            "page.html",
            "page.HTM",
            "logo.svg",
            "feed.xml",
            "report.pdf.apk",
            "lib.so",
            "tool.jar",
        ] {
            assert_eq!(view_refusal(name, None), Some(VIEW_REFUSED), "{name}");
        }
        for stored in [
            "application/vnd.android.package-archive",
            "text/html; charset=utf-8",
            "IMAGE/SVG+XML",
        ] {
            assert_eq!(
                view_refusal("download.pdf", Some(stored)),
                Some(VIEW_REFUSED),
                "{stored}"
            );
        }
        for name in [
            "공지.pdf",
            "붙임.hwp",
            "photo.jpg",
            "data.xlsx",
            "archive.zip",
            "x.apk.pdf",
            "apk",
        ] {
            assert_eq!(
                view_refusal(name, Some("application/octet-stream")),
                None,
                "{name}"
            );
        }
    }

    #[test]
    fn only_regular_files_inside_the_folder_are_taken() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join(ROOT).join(EXPORT);
        fs::create_dir_all(folder.join("1")).unwrap();
        let file = folder.join("1").join("a.ics");
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            within(&folder, &file).unwrap(),
            file.canonicalize().unwrap()
        );
        // Outside, through .., a folder, missing, a link out.
        let outside = root.path().join("rhythm.sqlite3");
        fs::write(&outside, b"db").unwrap();
        assert!(within(&folder, &outside).is_err());
        assert!(within(
            &folder,
            &folder
                .join("1")
                .join("..")
                .join("..")
                .join("..")
                .join("rhythm.sqlite3")
        )
        .is_err());
        assert!(within(&folder, &folder.join("1")).is_err());
        assert!(within(&folder, &folder.join("missing")).is_err());
        #[cfg(unix)]
        {
            let link = folder.join("1").join("link");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(within(&folder, &link).is_err());
        }
        // Another part of the bridge's folder is outside this one.
        for part in [VIEW, IMPORT] {
            let other = root.path().join(ROOT).join(part);
            fs::create_dir_all(&other).unwrap();
            assert!(within(&other, &file).is_err(), "{part}");
        }
    }
}
