//! Whether the bundled Linux llama.cpp build is there and starts (DECISIONS
//! D81). macOS and Windows always bundle theirs. A Linux build may not have
//! it: a development run before `node scripts/stage-llama.mjs`, or a build
//! whose system lacks a library the executable loads. The answer is
//! `platform_capabilities`' `local_ai` and refuses `ai_install` before
//! any model download.

use super::server::Launch;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

/// The `llama/` folder the worker runs from, set once at launch (`bundle`).
static BUNDLE: OnceLock<PathBuf> = OnceLock::new();
/// The last check and the executable it ran, kept until the file changes.
static CHECKED: Mutex<Option<(Identity, Result<(), String>)>> = Mutex::new(None);

/// `--version` prints two lines and exits; a load failure exits at once.
const VERSION_DEADLINE: Duration = Duration::from_secs(10);
const MAX_STDERR: u64 = 4096;
const START_FAILED: &str = "llama.cpp 실행 파일을 시작하지 못해 이 기기에서 분류 모델을 설치하거나 실행할 수 없습니다. 앱을 다시 설치해 주세요. 공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다.";

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

/// Picks and records the `llama/` folder the worker runs from; call once at
/// launch with `resource_dir()/llama`. That is `/usr/lib/Rhythm/llama` for the
/// `.deb` (`/usr/bin/rhythm`) and `target/<profile>/llama` for a Cargo build in
/// a folder named `target`. tauri-build also copies the resources beside a
/// development binary built elsewhere (a `CARGO_TARGET_DIR` of another name),
/// where `resource_dir()` falls back to `/usr/lib/Rhythm`: that copy is used
/// when the resource folder has no executable.
pub(crate) fn bundle(resource: PathBuf) -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let llama = locate(resource, exe_dir.as_deref());
    let _ = BUNDLE.set(llama.clone());
    llama
}

fn locate(resource: PathBuf, exe_dir: Option<&Path>) -> PathBuf {
    if executable(&resource).is_file() {
        return resource;
    }
    exe_dir
        .map(|dir| dir.join("llama"))
        .filter(|beside| executable(beside).is_file())
        .unwrap_or(resource)
}

/// The executable the worker starts on Linux.
pub(crate) fn executable(llama: &Path) -> PathBuf {
    llama.join("cpu").join("llama-server")
}

/// The Linux bundle below the `llama/` resource directory: the CPU build
/// only, as on Windows (`bundled` in `mod.rs` for the others).
pub(super) fn bundled(llama: &Path, pooling: &str) -> (Option<Launch>, Launch) {
    let cpu = Launch {
        executable: executable(llama),
        backend: "cpu",
        context: super::EMBED_CONTEXT,
        pooling: pooling.to_owned(),
    };
    (None, cpu)
}

/// Ok when the bundled `llama-server` exists and `--version` succeeds;
/// otherwise the sentence Settings shows. Blocking: call off the async runtime.
pub(crate) fn check() -> Result<(), String> {
    match BUNDLE.get() {
        Some(llama) => check_at(llama),
        None => Err(crate::platform_support::LOCAL_AI_UNSUPPORTED.into()),
    }
}

fn check_at(llama: &Path) -> Result<(), String> {
    let path = executable(llama);
    let metadata = std::fs::metadata(&path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .ok_or_else(|| crate::platform_support::LOCAL_AI_UNSUPPORTED.to_string())?;
    let identity = Identity {
        path: path.clone(),
        len: metadata.len(),
        modified: metadata.modified().ok(),
    };
    if let Some((seen, result)) = CHECKED.lock().ok().and_then(|checked| checked.clone()) {
        if seen == identity {
            return result;
        }
    }
    let result = run_version(&path);
    if let Err(error) = &result {
        eprintln!("AI engine: {} --version failed: {error}", path.display());
    }
    if let Ok(mut checked) = CHECKED.lock() {
        *checked = Some((identity, result.clone()));
    }
    result
}

/// Runs `<path> --version` with a deadline and maps a failure to a sentence.
fn run_version(path: &Path) -> Result<(), String> {
    let mut child = spawn(path).map_err(|error| {
        eprintln!("AI engine: could not start {}: {error}", path.display());
        START_FAILED.to_string()
    })?;
    // The reader ends when the process exits and closes its stderr.
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stderr) = stderr {
            let _ = stderr.take(MAX_STDERR).read_to_string(&mut text);
        }
        text
    });
    let deadline = Instant::now() + VERSION_DEADLINE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stderr = reader.join().unwrap_or_default();
    match status {
        Some(status) if status.success() => Ok(()),
        _ => Err(failure_sentence(&stderr)),
    }
}

/// A freshly written executable can be busy (ETXTBSY) while another thread's
/// fork still holds its write handle, as during a package upgrade; retry.
fn spawn(path: &Path) -> std::io::Result<std::process::Child> {
    let mut attempts = 0;
    loop {
        let result = Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        match result {
            Err(error) if error.raw_os_error() == Some(26) && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// The dynamic loader names a library it cannot find; the sentence names it so
/// the person knows which system package is missing.
fn failure_sentence(stderr: &str) -> String {
    const MARK: &str = "error while loading shared libraries: ";
    let library = stderr
        .find(MARK)
        .map(|at| &stderr[at + MARK.len()..])
        .and_then(|rest| rest.split(':').next())
        .map(str::trim)
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
        });
    match library {
        Some(name) => format!("llama.cpp 실행 파일에 필요한 시스템 라이브러리({name})가 없어 이 기기에서 분류 모델을 설치하거나 실행할 수 없습니다. 공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다."),
        None => START_FAILED.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A `cpu/llama-server` shell script below a fresh bundle directory.
    fn bundle(script: &str) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let cpu = directory.path().join("cpu");
        std::fs::create_dir(&cpu).unwrap();
        let path = cpu.join("llama-server");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        directory
    }

    #[test]
    fn a_bundle_without_the_executable_says_it_is_missing() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            check_at(directory.path()).unwrap_err(),
            crate::platform_support::LOCAL_AI_UNSUPPORTED
        );
        // A folder in the executable's place is not an executable either.
        std::fs::create_dir_all(executable(directory.path())).unwrap();
        assert_eq!(
            check_at(directory.path()).unwrap_err(),
            crate::platform_support::LOCAL_AI_UNSUPPORTED
        );
    }

    #[test]
    fn an_executable_that_answers_its_version_is_ready() {
        let directory = bundle(r#"[ "$1" = --version ] || exit 3; echo "version: test""#);
        assert_eq!(check_at(directory.path()), Ok(()));
    }

    #[test]
    fn a_missing_system_library_is_named() {
        let directory = bundle(
            "echo 'llama-server: error while loading shared libraries: libgomp.so.1: cannot open shared object file: No such file or directory' >&2; exit 127",
        );
        let reason = check_at(directory.path()).unwrap_err();
        assert!(
            reason.contains("시스템 라이브러리(libgomp.so.1)가 없어"),
            "{reason}"
        );
        assert!(reason.ends_with("공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다."));
    }

    #[test]
    fn other_failures_ask_for_a_reinstall() {
        for script in ["echo 'Illegal instruction' >&2; exit 132", "exit 1"] {
            let directory = bundle(script);
            assert_eq!(
                check_at(directory.path()).unwrap_err(),
                START_FAILED,
                "{script}"
            );
        }
        // Not executable at all.
        let directory = bundle("exit 0");
        let path = executable(directory.path());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(check_at(directory.path()).unwrap_err(), START_FAILED);
    }

    #[test]
    fn library_names_from_the_loader_are_bounded() {
        assert_eq!(failure_sentence(""), START_FAILED);
        assert_eq!(
            failure_sentence("error while loading shared libraries: <b>x</b>: cannot open"),
            START_FAILED
        );
        let long = format!(
            "error while loading shared libraries: lib{}.so: x",
            "a".repeat(80)
        );
        assert_eq!(failure_sentence(&long), START_FAILED);
    }

    #[test]
    fn the_result_is_kept_until_the_executable_changes() {
        let directory = bundle("exit 1");
        assert!(check_at(directory.path()).is_err());
        // A rewritten executable (a new size) is checked again.
        let path = executable(directory.path());
        std::fs::write(&path, "#!/bin/sh\n# now a working build\nexit 0\n").unwrap();
        assert_eq!(check_at(directory.path()), Ok(()));
    }

    #[test]
    fn the_resource_folder_wins_and_a_copy_beside_the_binary_stands_in() {
        let installed = binary_folder();
        let development = binary_folder();
        let empty = tempfile::tempdir().unwrap();
        // The .deb's /usr/lib/Rhythm/llama, or target/<profile>/llama.
        let resource = installed.path().join("llama");
        assert_eq!(locate(resource.clone(), Some(development.path())), resource);
        // A development binary outside a folder named target: its own copy.
        let missing = empty.path().join("usr/lib/Rhythm/llama");
        assert_eq!(
            locate(missing.clone(), Some(development.path())),
            development.path().join("llama")
        );
        // Neither: the resource folder, which the settings call missing.
        assert_eq!(locate(missing.clone(), Some(empty.path())), missing);
        assert_eq!(locate(missing.clone(), None), missing);
    }

    /// A folder holding `llama/cpu/llama-server`, as beside a built binary.
    fn binary_folder() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let llama = directory.path().join("llama");
        std::fs::create_dir_all(llama.join("cpu")).unwrap();
        std::fs::write(executable(&llama), "#!/bin/sh\nexit 0\n").unwrap();
        directory
    }

    /// The staged real build (`node scripts/stage-llama.mjs`) loads with the
    /// system's libraries alone. Returns early when nothing is staged.
    #[test]
    fn the_staged_build_starts() {
        let Some(llama) = super::super::staged_llama() else {
            eprintln!(
                "SKIPPED staged llama-server --version: run `node scripts/stage-llama.mjs` first"
            );
            return;
        };
        assert_eq!(check_at(&llama), Ok(()));
    }
}
