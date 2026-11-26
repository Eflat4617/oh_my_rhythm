//! Login startup on Linux (DECISIONS D80): an XDG autostart entry,
//! `$XDG_CONFIG_HOME/autostart/<identifier>.desktop` (`~/.config/autostart`
//! without the variable), that starts the installed executable with
//! `--autostart`.
//!
//! Only an installed app can turn it on: a development build's path (Cargo's
//! target folder, a worktree) never goes into the login items. An installed
//! app is the one a package puts in a prefix: the executable is
//! `<prefix>/bin/<name>` and the same prefix holds the app's desktop entry,
//! `<prefix>/share/applications/<identifier>.desktop`, whose `Exec` starts that
//! executable (by name or by path). The `.deb` installs `/usr/bin/<name>` and
//! `/usr/share/applications/<identifier>.desktop`; a test copies the executable
//! into a temporary prefix with an entry beside it.
//!
//! The state is always read from the file (never from the saved preference):
//! an entry the session would skip (`Hidden=true`, or
//! `X-GNOME-Autostart-enabled=false` as GNOME's startup settings write) reads
//! as off. Turning it on writes the whole entry again; turning it off removes
//! it. tauri-plugin-autostart is not used: its Linux entry always goes to
//! `~/.config/autostart` whatever `XDG_CONFIG_HOME` says, does not quote the
//! executable's path, and its plugin takes the running executable at startup.
use crate::platform_support::LINUX_AUTOSTART_NOT_INSTALLED;
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

/// The installed executable that a login entry may start.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Installed {
    pub(crate) exe: PathBuf,
}

/// Whether `exe` is an installed app with `identifier`: `<prefix>/bin/<name>`
/// with `<prefix>/share/applications/<identifier>.desktop` starting it.
pub(crate) fn installed(exe: &Path, identifier: &str) -> Result<Installed, &'static str> {
    let not_installed = LINUX_AUTOSTART_NOT_INSTALLED;
    let name = exe.file_name().ok_or(not_installed)?;
    let bin = exe.parent().ok_or(not_installed)?;
    if !exe.is_absolute() || bin.file_name() != Some("bin".as_ref()) {
        return Err(not_installed);
    }
    let prefix = bin.parent().ok_or(not_installed)?;
    let entry = prefix
        .join("share")
        .join("applications")
        .join(format!("{identifier}.desktop"));
    let text = fs::read_to_string(&entry).map_err(|_| not_installed)?;
    let program = value(&text, "Exec")
        .and_then(|exec| first_argument(&exec))
        .ok_or(not_installed)?;
    let starts_exe = if program.contains('/') {
        Path::new(&program) == exe
    } else {
        program.as_str() == name
    };
    if !starts_exe {
        return Err(not_installed);
    }
    Ok(Installed {
        exe: exe.to_path_buf(),
    })
}

/// Whether the running executable is the installed app.
pub(crate) fn current(identifier: &str) -> Result<Installed, &'static str> {
    let exe = std::env::current_exe().map_err(|_| LINUX_AUTOSTART_NOT_INSTALLED)?;
    installed(&exe, identifier)
}

/// `$XDG_CONFIG_HOME/autostart`, or `$HOME/.config/autostart` when the
/// variable is unset, empty or not absolute (the XDG Base Directory rule).
pub(crate) fn autostart_dir(
    config_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    let config = config_home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".config"))
        })?;
    Some(config.join("autostart"))
}

/// This user's autostart folder.
pub(crate) fn user_autostart_dir() -> io::Result<PathBuf> {
    autostart_dir(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_CONFIG_HOME과 HOME이 없습니다"))
}

/// The entry's file name: the login entry name of the identifier
/// (`lifecycle::autostart_name`), which the installed desktop entry shares.
pub(crate) fn file_name(identifier: &str) -> String {
    format!("{}.desktop", super::lifecycle::autostart_name(identifier))
}

/// The login entry for `exe`.
pub(crate) fn entry(product_name: &str, exe: &Path) -> io::Result<String> {
    let exe = exe.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "실행 파일 경로가 UTF-8이 아닙니다",
        )
    })?;
    let exec = quote_argument(exe)?;
    // TryExec names the executable itself: the session skips an entry whose
    // TryExec is gone, so an entry left in the user's folder after the
    // package is removed starts nothing (no maintainer script needed). Its
    // value is a plain string, with only the backslash escaped.
    let try_exec = exe.replace('\\', "\\\\");
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={product_name}\n\
         Comment=로그인할 때 {product_name}을 시작합니다.\n\
         TryExec={try_exec}\n\
         Exec={exec} {}\n\
         Terminal=false\n\
         StartupNotify=false\n\
         X-GNOME-Autostart-enabled=true\n",
        super::lifecycle::AUTOSTART_ARG
    ))
}

/// Whether the entry at `path` starts the app at login.
pub(crate) fn status(path: &Path) -> io::Result<bool> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let off =
        |key: &str, skipped: &str| value(&text, key).is_some_and(|value| value.trim() == skipped);
    Ok(!off("Hidden", "true") && !off("X-GNOME-Autostart-enabled", "false"))
}

/// Writes or removes the entry at `path` and reads it back.
pub(crate) fn set(
    path: &Path,
    enabled: bool,
    contents: impl FnOnce() -> io::Result<String>,
) -> io::Result<bool> {
    if enabled {
        let folder = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "자동 시작 폴더가 없습니다")
        })?;
        fs::create_dir_all(folder)?;
        let contents = contents()?;
        // Whole or not at all: the session never reads half an entry.
        let partial = folder.join(format!(
            ".{}.{}.partial",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("rhythm"),
            std::process::id()
        ));
        fs::write(&partial, contents)
            .and_then(|()| fs::rename(&partial, path))
            .inspect_err(|_| {
                let _ = fs::remove_file(&partial);
            })?;
    } else {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    status(path)
}

/// The value of `key` in the entry's `[Desktop Entry]` group, with the
/// string escapes (`\s`, `\n`, `\t`, `\r`, `\\`) undone.
fn value(text: &str, key: &str) -> Option<String> {
    let mut group = None;
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            group = Some(line.trim_end());
            continue;
        }
        if group != Some("[Desktop Entry]") {
            continue;
        }
        let Some((name, raw)) = line.split_once('=') else {
            continue;
        };
        if name.trim_end() == key {
            return Some(unescape(raw.trim_start()));
        }
    }
    None
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut characters = raw.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// The program an `Exec` value starts: its first argument, unquoted.
fn first_argument(exec: &str) -> Option<String> {
    let exec = exec.trim_start();
    let mut characters = exec.chars();
    let mut argument = String::new();
    if exec.starts_with('"') {
        characters.next();
        while let Some(character) = characters.next() {
            match character {
                '"' => return Some(argument),
                '\\' => argument.push(characters.next()?),
                other => argument.push(other),
            }
        }
        None
    } else {
        argument.extend(characters.take_while(|character| !character.is_whitespace()));
        (!argument.is_empty()).then_some(argument)
    }
}

/// One `Exec` argument as the Desktop Entry Specification wants it: quoted
/// when it holds a reserved character, `%` doubled, then the string escape
/// of the backslash.
fn quote_argument(argument: &str) -> io::Result<String> {
    const RESERVED: &[char] = &[
        ' ', '\t', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`',
    ];
    if argument.is_empty() || argument.chars().any(|character| character.is_control()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "실행 파일 경로를 자동 시작 항목에 적을 수 없습니다",
        ));
    }
    let quoted = if argument.contains(RESERVED) {
        let mut quoted = String::from("\"");
        for character in argument.chars() {
            if matches!(character, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(character);
        }
        quoted.push('"');
        quoted
    } else {
        argument.to_string()
    };
    Ok(quoted.replace('%', "%%").replace('\\', "\\\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "io.github.eflat4617.ohmyrhythm";

    /// A prefix with the executable and, when `exec` is given, the app's
    /// desktop entry beside it.
    fn prefix(root: &Path, exec: Option<&str>) -> PathBuf {
        let bin = root.join("usr").join("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("rhythm");
        fs::write(&exe, b"").unwrap();
        if let Some(exec) = exec {
            let applications = root.join("usr").join("share").join("applications");
            fs::create_dir_all(&applications).unwrap();
            fs::write(
                applications.join(format!("{ID}.desktop")),
                format!(
                    "[Desktop Entry]\nType=Application\nName=Rhythm\nExec={exec}\nIcon=rhythm\n"
                ),
            )
            .unwrap();
        }
        exe
    }

    #[test]
    fn a_packaged_executable_with_its_desktop_entry_is_installed() {
        let root = tempfile::tempdir().unwrap();
        let exe = prefix(root.path(), Some("rhythm"));
        assert_eq!(installed(&exe, ID), Ok(Installed { exe: exe.clone() }));
        // By path too, and with field codes after it.
        let exe = prefix(root.path(), Some(&format!("{} %U", exe.display())));
        assert!(installed(&exe, ID).is_ok());
        let quoted = tempfile::tempdir().unwrap();
        let spaced = quoted.path().join("my apps");
        let exe = prefix(&spaced, None);
        let applications = spaced.join("usr").join("share").join("applications");
        fs::create_dir_all(&applications).unwrap();
        fs::write(
            applications.join(format!("{ID}.desktop")),
            format!("[Desktop Entry]\nExec=\"{}\" --flag\n", exe.display()),
        )
        .unwrap();
        assert!(installed(&exe, ID).is_ok());
    }

    #[test]
    fn a_development_build_is_not_installed() {
        let root = tempfile::tempdir().unwrap();
        // Cargo's target folder: not a `bin` folder, whatever lies around it.
        let debug = root.path().join("target").join("debug");
        fs::create_dir_all(&debug).unwrap();
        let exe = debug.join("rhythm");
        fs::write(&exe, b"").unwrap();
        assert_eq!(installed(&exe, ID), Err(LINUX_AUTOSTART_NOT_INSTALLED));
        // A `bin` folder without the app's desktop entry (cargo install).
        let cargo = tempfile::tempdir().unwrap();
        let exe = prefix(cargo.path(), None);
        assert_eq!(installed(&exe, ID), Err(LINUX_AUTOSTART_NOT_INSTALLED));
        // An entry that starts another program, or another identifier's entry.
        let other = tempfile::tempdir().unwrap();
        let exe = prefix(other.path(), Some("/opt/other/bin/rhythm"));
        assert_eq!(installed(&exe, ID), Err(LINUX_AUTOSTART_NOT_INSTALLED));
        let exe = prefix(other.path(), Some("rhythm-beta"));
        assert_eq!(installed(&exe, ID), Err(LINUX_AUTOSTART_NOT_INSTALLED));
        let exe = prefix(other.path(), Some("rhythm"));
        assert_eq!(
            installed(&exe, "io.github.eflat4617.ohmyrhythm.validation"),
            Err(LINUX_AUTOSTART_NOT_INSTALLED)
        );
        // A relative path is never trusted.
        assert_eq!(
            installed(Path::new("usr/bin/rhythm"), ID),
            Err(LINUX_AUTOSTART_NOT_INSTALLED)
        );
        // The tests' own executable is Cargo's, so the running one is not installed.
        assert_eq!(current(ID), Err(LINUX_AUTOSTART_NOT_INSTALLED));
    }

    #[test]
    fn the_autostart_folder_follows_xdg_config_home() {
        let dir = |config: Option<&str>, home: Option<&str>| {
            autostart_dir(config.map(Into::into), home.map(Into::into))
        };
        assert_eq!(
            dir(Some("/tmp/check/config"), Some("/home/someone")),
            Some(PathBuf::from("/tmp/check/config/autostart"))
        );
        for unusable in [None, Some(""), Some("relative/config")] {
            assert_eq!(
                dir(unusable, Some("/home/someone")),
                Some(PathBuf::from("/home/someone/.config/autostart"))
            );
        }
        assert_eq!(dir(None, None), None);
        assert_eq!(dir(Some("config"), Some("home")), None);
        assert_eq!(file_name(ID), format!("{ID}.desktop"));
    }

    #[test]
    fn the_entry_starts_the_installed_executable_at_login() {
        let text = entry("Rhythm", Path::new("/usr/bin/rhythm")).unwrap();
        assert_eq!(
            text,
            "[Desktop Entry]\nType=Application\nName=Rhythm\nComment=로그인할 때 Rhythm을 시작합니다.\n\
             TryExec=/usr/bin/rhythm\nExec=/usr/bin/rhythm --autostart\nTerminal=false\nStartupNotify=false\n\
             X-GNOME-Autostart-enabled=true\n"
        );
        // The session skips the entry once the package (the executable) is gone.
        assert_eq!(value(&text, "TryExec").as_deref(), Some("/usr/bin/rhythm"));
        assert_eq!(
            value(&text, "Exec").as_deref(),
            Some("/usr/bin/rhythm --autostart")
        );
        assert_eq!(
            first_argument(&value(&text, "Exec").unwrap()).as_deref(),
            Some("/usr/bin/rhythm")
        );
    }

    #[test]
    fn exec_paths_are_quoted_as_the_specification_says() {
        let exec = |path: &str| value(&entry("Rhythm", Path::new(path)).unwrap(), "Exec").unwrap();
        assert_eq!(
            exec("/opt/my apps/bin/rhythm"),
            "\"/opt/my apps/bin/rhythm\" --autostart"
        );
        assert_eq!(
            exec("/opt/100%/bin/rhythm"),
            "/opt/100%%/bin/rhythm --autostart"
        );
        // The file holds the string escape of the backslash over the quoting.
        let text = entry("Rhythm", Path::new("/opt/a\"b$c/bin/rhythm")).unwrap();
        assert!(
            text.contains("Exec=\"/opt/a\\\\\"b\\\\$c/bin/rhythm\" --autostart\n"),
            "{text}"
        );
        // Whatever the quoting, reading the entry back gives the path.
        for path in [
            "/opt/my apps/bin/rhythm",
            "/opt/a\"b$c/bin/rhythm",
            "/opt/x\\y/bin/rhythm",
        ] {
            assert_eq!(first_argument(&exec(path)).as_deref(), Some(path), "{path}");
            // TryExec is a plain string: no quoting, the same path read back.
            let text = entry("Rhythm", Path::new(path)).unwrap();
            assert_eq!(value(&text, "TryExec").as_deref(), Some(path), "{path}");
        }
        assert!(entry("Rhythm", Path::new("/opt/line\nbreak/rhythm")).is_err());
    }

    #[test]
    fn turning_it_on_and_off_writes_and_removes_the_entry() {
        let config = tempfile::tempdir().unwrap();
        let path = autostart_dir(Some(config.path().into()), None)
            .unwrap()
            .join(file_name(ID));
        assert!(!status(&path).unwrap());
        let contents = || entry("Rhythm", Path::new("/usr/bin/rhythm"));
        assert!(set(&path, true, contents).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), contents().unwrap());
        // Nothing else is left in the folder.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        // An entry the session skips reads as off, and turning it on again
        // writes the whole entry.
        for skipped in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
            fs::write(
                &path,
                format!("[Desktop Entry]\nExec=/usr/bin/rhythm --autostart\n{skipped}\n"),
            )
            .unwrap();
            assert!(!status(&path).unwrap(), "{skipped}");
            assert!(set(&path, true, contents).unwrap());
            assert_eq!(fs::read_to_string(&path).unwrap(), contents().unwrap());
        }
        // Keys of another group do not count.
        fs::write(
            &path,
            "[Desktop Entry]\nExec=rhythm\n[Desktop Action x]\nHidden=true\n",
        )
        .unwrap();
        assert!(status(&path).unwrap());
        assert!(!set(&path, false, contents).unwrap());
        assert!(!path.exists());
        // Off when already off.
        assert!(!set(&path, false, contents).unwrap());
        // A failed write leaves nothing behind and reports the error.
        let failing = || Err(io::Error::other("no entry"));
        assert!(set(&path, true, failing).is_err());
        assert!(!path.exists());
    }
}
