use serde::Serialize;
/// Whether this OS has the native implementations of the platform features
/// below. macOS and Windows do; Linux keeps logins and keys in Secret Service
/// (`credential_store_linux.rs`, DECISIONS D78), sends OS notifications to
/// the desktop's notification server (`proactive/notifier_linux.rs`), runs
/// the bundled llama.cpp when it starts (`intelligence/runtime_linux.rs`) and
/// has a tray and login startup (`core/tray_linux.rs`, `core/autostart_linux.rs`,
/// DECISIONS D80) usable only when the desktop and the install allow them, and
/// the Android app has its own credential store (`credential_store_android.rs`)
/// and OS notifications
/// (`proactive/notifier_android.rs`) and none of the others (PHASE6-PLAN
/// §2.3).
pub(crate) const NATIVE_FEATURES: bool = cfg!(any(target_os = "macos", windows));
/// Why each feature without an implementation on this OS is off; the backend
/// refuses those commands with the same text.
pub(crate) const TRAY_UNSUPPORTED: &str = unsupported_text(Platform::CURRENT, Feature::Tray);
/// Login startup is native on macOS and Windows and an XDG autostart entry on
/// Linux, so only the phone refuses it.
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub(crate) const AUTOSTART_UNSUPPORTED: &str =
    unsupported_text(Platform::CURRENT, Feature::Autostart);
pub(crate) const CREDENTIALS_UNSUPPORTED: &str =
    unsupported_text(Platform::CURRENT, Feature::Credentials);
pub(crate) const LOCAL_AI_UNSUPPORTED: &str = unsupported_text(Platform::CURRENT, Feature::LocalAi);
/// Why Linux cannot keep logins and keys right now (DECISIONS D78): no Secret
/// Service answers on the session bus, or its default keyring is locked or
/// missing (`credential_store_linux::Closed`). The settings show the reason
/// and the save commands refuse with it.
#[cfg(any(target_os = "linux", test))]
pub(crate) const SECRET_SERVICE_MISSING: &str =
    unsupported_text(Platform::Linux, Feature::Credentials);
#[cfg(any(target_os = "linux", test))]
pub(crate) const SECRET_SERVICE_LOCKED: &str = "운영체제 보안 저장소의 기본 키링이 잠겨 있거나 없어 로그인 정보와 키를 저장할 수 없습니다. 키링의 잠금을 푼 뒤 다시 시도해 주세요.";

/// The platforms the app is built for. macOS and Windows are the distribution
/// targets, Linux a development build (DECISIONS U6) and Android the phone app
/// (DECISIONS U12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Platform {
    MacOs,
    Windows,
    Linux,
    Android,
}

impl Platform {
    /// The platform this binary was built for. Any other target reads as the
    /// Linux development build, as before Android existed.
    pub(crate) const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else if cfg!(windows) {
        Self::Windows
    } else if cfg!(target_os = "android") {
        Self::Android
    } else {
        Self::Linux
    };

    const fn native(self) -> bool {
        matches!(self, Self::MacOs | Self::Windows)
    }
}

/// The features whose implementation is native to macOS and Windows.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Feature {
    Tray,
    Autostart,
    Credentials,
    LocalAi,
}

/// The sentence that says why `feature` is off on `platform`. macOS and
/// Windows implement every feature, so their text is never shown; they keep
/// the Linux sentence they always had.
const fn unsupported_text(platform: Platform, feature: Feature) -> &'static str {
    match (platform, feature) {
        (Platform::Android, Feature::Tray) => "휴대폰 앱에는 시스템 트레이가 없습니다.",
        (Platform::Android, Feature::Autostart) => {
            "휴대폰 앱은 로그인할 때 자동으로 시작하지 않습니다."
        }
        (Platform::Android, Feature::Credentials) => {
            "휴대폰 앱이 Android 보안 저장소(Keystore)를 열지 못해 로그인 정보를 저장할 수 없습니다."
        }
        (Platform::Android, Feature::LocalAi) => "휴대폰 앱에서는 이 기기에서 분류 모델을 설치하거나 실행할 수 없습니다. 공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다.",
        // Linux bundles the CPU build (D81); a development run before staging
        // has none, and the backend refuses with this sentence.
        (Platform::Linux, Feature::LocalAi) => "이 Linux 빌드에는 llama.cpp 실행 파일이 들어 있지 않아 이 기기에서 분류 모델을 설치하거나 실행할 수 없습니다. 공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다.",
        (_, Feature::Tray) => "Linux 개발 빌드에서는 시스템 트레이를 쓰지 않아 켤 수 없습니다.",
        (_, Feature::Autostart) => "Linux 개발 빌드에서는 로그인 시 자동 시작을 지원하지 않습니다.",
        (_, Feature::Credentials) => "운영체제 보안 저장소(GNOME 키링이나 KWallet 같은 Secret Service)가 응답하지 않아 로그인 정보와 키를 저장할 수 없습니다. 키링 서비스가 실행 중인지 확인해 주세요.",
        (_, Feature::LocalAi) => "Linux 개발 빌드에는 llama.cpp 실행 파일이 없어 이 기기에서 분류 모델을 설치하거나 실행할 수 없습니다. 공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다.",
    }
}

/// What the settings say about notifications that cannot be delivered.
const fn notification_hint(platform: Platform) -> &'static str {
    match platform {
        Platform::Windows => "Windows 알림 설정과 앱 설치 상태를 확인해 주세요.",
        Platform::MacOs => "운영체제의 알림 설정에서 Rhythm 알림을 허용해 주세요.",
        Platform::Linux => {
            "데스크톱의 알림 서버가 응답하지 않아 운영체제 알림을 보낼 수 없습니다. 세션의 알림 서비스(org.freedesktop.Notifications)가 실행 중인지 확인한 뒤 새로고침해 주세요."
        }
        Platform::Android => {
            "휴대폰 앱의 알림이 꺼져 있습니다. 알림 권한을 허용하거나 Android 설정 › 앱 › Rhythm › 알림에서 켜 주세요."
        }
    }
}

/// Why Linux's tray (a StatusNotifierItem, DECISIONS D80) cannot be used now:
/// the AppIndicator library tray-icon loads is missing (`core/tray_linux.rs`
/// names the files it looks for).
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_TRAY_NO_LIBRARY: &str = "시스템 트레이 라이브러리(libayatana-appindicator3)가 없어 트레이 아이콘을 띄울 수 없습니다. libayatana-appindicator3-1 패키지를 설치하고 Rhythm을 다시 시작해 주세요.";
/// No StatusNotifierItem host on the session bus: an icon would show nowhere,
/// so closing the window cannot hide it.
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_TRAY_NO_HOST: &str = "이 데스크톱에는 트레이 아이콘을 보여 줄 곳(StatusNotifierItem 호스트)이 없어 켤 수 없습니다. GNOME에서는 ‘AppIndicator and KStatusNotifierItem Support’ 확장(Ubuntu에서는 Ubuntu AppIndicators)을 켜면 쓸 수 있습니다.";
/// No session bus to look for a host on.
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_TRAY_NO_BUS: &str =
    "세션 D-Bus에 연결하지 못해 트레이 아이콘을 보여 줄 곳을 찾을 수 없습니다.";
/// The library loaded but the icon could not be made.
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_TRAY_FAILED: &str = "트레이 아이콘을 만들지 못해 켤 수 없습니다.";
/// Login startup only from an installed app (DECISIONS D80): never a
/// development build's path in the login items.
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_AUTOSTART_NOT_INSTALLED: &str = "로그인 시 자동 시작은 설치한 Rhythm(.deb)에서만 켤 수 있습니다. 지금 실행 중인 것은 설치되지 않은 개발 빌드입니다.";

/// What the settings say on Linux when the notification server shows
/// notifications but cannot report a click (no `actions` capability).
const LINUX_NOTIFICATION_CLICKS: &str = "이 데스크톱의 알림 서버는 알림 누르기를 지원하지 않습니다. 알림은 오지만, 눌러도 Rhythm이 열리거나 그 화면으로 가지 않습니다.";

const UPDATER_MANUAL: &str = "새 버전을 내려받아 직접 설치합니다.";
/// The phone's document picker (`files.rs`); the desktop has file dialogs.
const DOCUMENT_PICKER_DESKTOP: &str =
    "데스크톱 앱은 운영체제의 파일 대화상자로 저장 위치와 파일을 고릅니다.";
const DOCUMENT_PICKER_UNAVAILABLE: &str =
    "휴대폰 앱이 Android 문서 고르기를 준비하지 못해 파일을 저장하거나 가져올 수 없습니다.";
const UPDATER_ANDROID: &str =
    "휴대폰 앱은 업데이트를 확인하지 않습니다. 새 APK를 내려받아 직접 설치합니다.";
/// Linux is a personal install with no in-app update (DECISIONS D82,
/// `updater::IN_APP_UPDATES`): a new `.deb` goes over the installed one.
const UPDATER_LINUX: &str = "Linux용 Rhythm은 앱 안에서 업데이트하지 않습니다. 새 .deb 파일을 받아 지금 설치된 것 위에 덮어 설치합니다.";

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct FeatureSupport {
    available: bool,
    /// False when this OS has no implementation at all, as opposed to a
    /// feature that exists but is not usable right now (permission, install).
    supported: bool,
    reason: Option<String>,
}
impl FeatureSupport {
    /// A feature Linux has, usable now or not for the reason given.
    fn linux(usable: Result<(), &'static str>) -> Self {
        Self {
            available: usable.is_ok(),
            supported: true,
            reason: usable.err().map(Into::into),
        }
    }
    fn native(platform: Platform, feature: Feature) -> Self {
        let native = platform.native();
        Self {
            available: native,
            supported: native,
            reason: (!native).then(|| unsupported_text(platform, feature).into()),
        }
    }
}
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct PlatformCapabilities {
    notifications: FeatureSupport,
    restore: FeatureSupport,
    updater: FeatureSupport,
    tray: FeatureSupport,
    autostart: FeatureSupport,
    credentials: FeatureSupport,
    local_ai: FeatureSupport,
    /// Saving, picking and viewing files through Android's document picker
    /// (`files_*` commands); the desktop's dialogs are not this feature.
    document_picker: FeatureSupport,
}

/// What the running app observed: restore support, the OS notification
/// authorization, whether this build has an update address and key, whether
/// the credential store opens (read on Android and Linux, with Linux's reason
/// when it does not; macOS and Windows answer from the build alone) and
/// whether the document picker's bridge loaded (read on Android only).
pub(crate) struct Observed<'a> {
    pub(crate) restore: Result<(), String>,
    pub(crate) notification_authorization: &'a str,
    /// Whether a click on a notification comes back to the app: on Linux the
    /// notification server must show actions; the others always report it.
    pub(crate) notification_clicks: bool,
    pub(crate) updater_configured: bool,
    pub(crate) credential_store: Result<(), &'static str>,
    pub(crate) document_picker: bool,
    /// Linux only: whether the tray can restore the window now (the
    /// AppIndicator library and a StatusNotifierItem host) and whether login
    /// startup can be turned on (an installed app). The others answer from
    /// the build.
    pub(crate) linux_tray: Result<(), &'static str>,
    pub(crate) linux_autostart: Result<(), &'static str>,
    /// Linux only: whether the bundled llama.cpp build is there and starts
    /// (`intelligence/runtime_linux.rs`), or why not.
    pub(crate) local_ai: Result<(), String>,
}

/// The feature table for `platform`, kept pure so every platform's answers
/// are tested on any host.
pub(crate) fn capabilities_for(platform: Platform, observed: Observed<'_>) -> PlatformCapabilities {
    let restore = match observed.restore {
        Ok(()) => FeatureSupport {
            available: true,
            supported: true,
            reason: None,
        },
        Err(reason) => FeatureSupport {
            available: false,
            supported: true,
            reason: Some(reason),
        },
    };
    // macOS provisional/ephemeral authorization also permits delivery.
    let available = matches!(
        observed.notification_authorization,
        "authorized" | "granted" | "provisional" | "ephemeral"
    );
    // Android has a store of its own (PHASE6-PLAN §2.5) that can still fail
    // to open on a device; the reason then says so. Linux's Secret Service
    // (D78) can be missing or locked, and says which.
    let credentials = match platform {
        Platform::Android => {
            let available = observed.credential_store.is_ok();
            FeatureSupport {
                available,
                supported: true,
                reason: (!available)
                    .then(|| unsupported_text(platform, Feature::Credentials).into()),
            }
        }
        Platform::Linux => FeatureSupport {
            available: observed.credential_store.is_ok(),
            supported: true,
            reason: observed.credential_store.err().map(Into::into),
        },
        Platform::MacOs | Platform::Windows => {
            FeatureSupport::native(platform, Feature::Credentials)
        }
    };
    let updater = match platform {
        Platform::Android => FeatureSupport {
            available: false,
            supported: false,
            reason: Some(UPDATER_ANDROID.into()),
        },
        Platform::Linux => FeatureSupport {
            available: false,
            supported: false,
            reason: Some(UPDATER_LINUX.into()),
        },
        Platform::MacOs | Platform::Windows => {
            let configured = observed.updater_configured;
            FeatureSupport {
                available: configured,
                supported: true,
                reason: (!configured).then(|| UPDATER_MANUAL.into()),
            }
        }
    };
    let document_picker = if platform == Platform::Android {
        let available = observed.document_picker;
        FeatureSupport {
            available,
            supported: true,
            reason: (!available).then(|| DOCUMENT_PICKER_UNAVAILABLE.into()),
        }
    } else {
        FeatureSupport {
            available: false,
            supported: false,
            reason: Some(DOCUMENT_PICKER_DESKTOP.into()),
        }
    };
    PlatformCapabilities {
        restore,
        notifications: FeatureSupport {
            available,
            // Android has OS notifications of its own (PHASE6-PLAN §2.4), and
            // Linux the desktop's notification server (DECISIONS D79).
            supported: platform.native() || matches!(platform, Platform::Android | Platform::Linux),
            // Only Linux says something while notifications are available: a
            // server that cannot report a click.
            reason: if !available {
                Some(notification_hint(platform).into())
            } else if platform == Platform::Linux && !observed.notification_clicks {
                Some(LINUX_NOTIFICATION_CLICKS.into())
            } else {
                None
            },
        },
        updater,
        // Linux has both (DECISIONS D80), usable only as the desktop and the
        // install allow.
        tray: if platform == Platform::Linux {
            FeatureSupport::linux(observed.linux_tray)
        } else {
            FeatureSupport::native(platform, Feature::Tray)
        },
        autostart: if platform == Platform::Linux {
            FeatureSupport::linux(observed.linux_autostart)
        } else {
            FeatureSupport::native(platform, Feature::Autostart)
        },
        credentials,
        // Linux runs the bundled CPU build once it is there and starts (D81).
        local_ai: if platform == Platform::Linux {
            let runtime = observed.local_ai;
            FeatureSupport {
                available: runtime.is_ok(),
                supported: true,
                reason: runtime.err(),
            }
        } else {
            FeatureSupport::native(platform, Feature::LocalAi)
        },
        document_picker,
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn platform_capabilities(
    state: tauri::State<'_, crate::AppState>,
) -> Result<PlatformCapabilities, String> {
    let credential_store = state.archive.cybercampus.vault.availability();
    #[cfg(target_os = "android")]
    let document_picker = crate::files_android::available();
    #[cfg(not(target_os = "android"))]
    let document_picker = false;
    // Runs `llama-server --version` the first time, then reads the result.
    #[cfg(target_os = "linux")]
    let local_ai = tokio::task::spawn_blocking(crate::intelligence::runtime_linux::check)
        .await
        .unwrap_or_else(|_| Err(LOCAL_AI_UNSUPPORTED.into()));
    #[cfg(not(target_os = "linux"))]
    let local_ai = Ok(());
    let restore = crate::backup::backup_restore_support(state);
    // Linux reads the server once for both: whether it answers and whether it
    // shows actions.
    #[cfg(target_os = "linux")]
    let (authorization, notification_clicks) = {
        let (authorization, clicks) = crate::proactive::linux_state().await;
        (authorization.to_owned(), clicks)
    };
    #[cfg(not(target_os = "linux"))]
    let (authorization, notification_clicks) = (
        crate::notification_permission::notification_authorization_status().await,
        true,
    );
    #[cfg(target_os = "linux")]
    let (linux_tray, linux_autostart) = (
        crate::core::lifecycle::linux_tray_usable(),
        crate::core::lifecycle::linux_autostart_usable(),
    );
    #[cfg(not(target_os = "linux"))]
    let (linux_tray, linux_autostart) = (Ok(()), Ok(()));
    Ok(capabilities_for(
        Platform::CURRENT,
        Observed {
            restore,
            notification_authorization: &authorization,
            notification_clicks,
            updater_configured: crate::updater::updater_configured(),
            credential_store,
            document_picker,
            linux_tray,
            linux_autostart,
            local_ai,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Platform; 4] = [
        Platform::MacOs,
        Platform::Windows,
        Platform::Linux,
        Platform::Android,
    ];

    fn observed(authorization: &str, updater_configured: bool) -> Observed<'_> {
        Observed {
            restore: Ok(()),
            notification_authorization: authorization,
            notification_clicks: true,
            updater_configured,
            credential_store: Ok(()),
            document_picker: true,
            linux_tray: Ok(()),
            linux_autostart: Ok(()),
            local_ai: Ok(()),
        }
    }

    fn reason(support: &FeatureSupport) -> &str {
        support.reason.as_deref().unwrap_or_default()
    }

    #[test]
    fn the_current_platform_matches_the_build_target() {
        let expected = if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "android") {
            Platform::Android
        } else {
            Platform::Linux
        };
        assert_eq!(Platform::CURRENT, expected);
        assert_eq!(Platform::CURRENT.native(), NATIVE_FEATURES);
    }

    #[test]
    fn macos_and_windows_implement_every_native_feature() {
        for platform in [Platform::MacOs, Platform::Windows] {
            let table = capabilities_for(platform, observed("authorized", true));
            for feature in [
                &table.tray,
                &table.autostart,
                &table.credentials,
                &table.local_ai,
            ] {
                assert_eq!(
                    feature,
                    &FeatureSupport {
                        available: true,
                        supported: true,
                        reason: None
                    },
                    "{platform:?}"
                );
            }
            assert!(table.notifications.available && table.notifications.supported);
            assert!(table.updater.available && table.updater.supported);
        }
    }

    #[test]
    fn linux_keeps_its_development_build_sentences() {
        let table = capabilities_for(Platform::Linux, observed("unavailable", false));
        // Notifications are the desktop's notification server's
        // (DECISIONS D79): supported, and unavailable without a server.
        assert!(table.notifications.supported && !table.notifications.available);
        assert_eq!(
            reason(&table.notifications),
            notification_hint(Platform::Linux)
        );
        // A personal install (DECISIONS D82): no in-app update, even with a
        // key compiled in; a new .deb goes over the installed one.
        for configured in [false, true] {
            let table = capabilities_for(Platform::Linux, observed("unavailable", configured));
            assert_eq!(
                table.updater,
                FeatureSupport {
                    available: false,
                    supported: false,
                    reason: Some(UPDATER_LINUX.into())
                }
            );
        }
        assert!(UPDATER_LINUX.contains(".deb"));
        assert!(UPDATER_LINUX.contains("덮어 설치"));
        assert_ne!(UPDATER_LINUX, UPDATER_ANDROID);
    }

    #[test]
    fn android_has_its_own_sentences_and_no_updater() {
        let table = capabilities_for(Platform::Android, observed("unavailable", true));
        let linux = capabilities_for(Platform::Linux, observed("unavailable", true));
        for (phone, desktop) in [
            (&table.tray, &linux.tray),
            (&table.autostart, &linux.autostart),
            (&table.local_ai, &linux.local_ai),
        ] {
            assert!(!phone.available && !phone.supported);
            assert!(reason(phone).starts_with("휴대폰 앱"), "{}", reason(phone));
            assert!(!reason(phone).contains("Linux"));
            assert_ne!(reason(phone), reason(desktop));
        }
        // Notifications exist on the phone; without the permission the
        // reason says where to turn them on.
        assert!(!table.notifications.available && table.notifications.supported);
        assert!(reason(&table.notifications).starts_with("휴대폰 앱"));
        assert!(reason(&table.notifications).contains("Android 설정"));
        assert_ne!(reason(&table.notifications), reason(&linux.notifications));
        let allowed = capabilities_for(Platform::Android, observed("authorized", false));
        assert_eq!(
            allowed.notifications,
            FeatureSupport {
                available: true,
                supported: true,
                reason: None
            }
        );
        // A build-time update key changes nothing: the phone installs APKs.
        assert_eq!(
            table.updater,
            FeatureSupport {
                available: false,
                supported: false,
                reason: Some(UPDATER_ANDROID.into())
            }
        );
        assert!(reason(&table.local_ai)
            .ends_with("공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다."));
    }

    #[test]
    fn restore_and_notification_authorization_pass_through_on_every_platform() {
        for platform in ALL {
            let table = capabilities_for(
                platform,
                Observed {
                    restore: Err("복원할 수 없습니다.".into()),
                    notification_authorization: "denied",
                    notification_clicks: false,
                    updater_configured: false,
                    credential_store: Err(SECRET_SERVICE_MISSING),
                    document_picker: false,
                    linux_tray: Err(LINUX_TRAY_NO_HOST),
                    linux_autostart: Err(LINUX_AUTOSTART_NOT_INSTALLED),
                    local_ai: Err("실행 파일이 없습니다.".into()),
                },
            );
            assert_eq!(
                table.restore,
                FeatureSupport {
                    available: false,
                    supported: true,
                    reason: Some("복원할 수 없습니다.".into())
                }
            );
            assert!(!table.notifications.available);
            assert_eq!(
                reason(&table.notifications),
                notification_hint(platform),
                "{platform:?}"
            );
            for status in ["authorized", "granted", "provisional", "ephemeral"] {
                let table = capabilities_for(platform, observed(status, false));
                assert!(table.notifications.available, "{platform:?} {status}");
                assert_eq!(table.notifications.reason, None);
                assert!(table.restore.available);
            }
        }
    }

    #[test]
    fn linux_notifications_follow_the_desktops_notification_server() {
        // A server that answers and shows actions: nothing to say.
        let ready = capabilities_for(Platform::Linux, observed("authorized", false));
        assert_eq!(
            ready.notifications,
            FeatureSupport {
                available: true,
                supported: true,
                reason: None
            }
        );
        // One without actions: notifications come, clicks do not.
        let no_clicks = capabilities_for(
            Platform::Linux,
            Observed {
                notification_clicks: false,
                ..observed("authorized", false)
            },
        );
        assert_eq!(
            no_clicks.notifications,
            FeatureSupport {
                available: true,
                supported: true,
                reason: Some(LINUX_NOTIFICATION_CLICKS.into())
            }
        );
        // No server: supported, not available, and the reason says where to look.
        let none = capabilities_for(
            Platform::Linux,
            Observed {
                notification_clicks: false,
                ..observed("unavailable", false)
            },
        );
        assert!(none.notifications.supported && !none.notifications.available);
        assert!(reason(&none.notifications).contains("org.freedesktop.Notifications"));
        assert!(!reason(&none.notifications).contains("개발 빌드"));
        // The click note is Linux's alone: the others report clicks themselves.
        for platform in [Platform::MacOs, Platform::Windows, Platform::Android] {
            let table = capabilities_for(
                platform,
                Observed {
                    notification_clicks: false,
                    ..observed("authorized", false)
                },
            );
            assert_eq!(table.notifications.reason, None, "{platform:?}");
        }
    }

    #[test]
    fn linux_says_whether_its_tray_and_login_startup_can_be_used_now() {
        // DECISIONS D80: both exist on Linux; the tray needs the AppIndicator
        // library and a StatusNotifierItem host, login startup an installed app.
        let ready = capabilities_for(Platform::Linux, observed("authorized", false));
        let usable = FeatureSupport {
            available: true,
            supported: true,
            reason: None,
        };
        assert_eq!(ready.tray, usable);
        assert_eq!(ready.autostart, usable);
        for (tray, autostart) in [
            (LINUX_TRAY_NO_HOST, LINUX_AUTOSTART_NOT_INSTALLED),
            (LINUX_TRAY_NO_LIBRARY, LINUX_AUTOSTART_NOT_INSTALLED),
            (LINUX_TRAY_NO_BUS, LINUX_AUTOSTART_NOT_INSTALLED),
            (LINUX_TRAY_FAILED, LINUX_AUTOSTART_NOT_INSTALLED),
        ] {
            let table = capabilities_for(
                Platform::Linux,
                Observed {
                    linux_tray: Err(tray),
                    linux_autostart: Err(autostart),
                    ..observed("authorized", false)
                },
            );
            assert_eq!(
                table.tray,
                FeatureSupport {
                    available: false,
                    supported: true,
                    reason: Some(tray.into())
                }
            );
            assert_eq!(
                table.autostart,
                FeatureSupport {
                    available: false,
                    supported: true,
                    reason: Some(autostart.into())
                }
            );
            // The real state, not the old development-build sentences.
            assert!(!reason(&table.tray).contains("개발 빌드에서는"));
            assert!(!reason(&table.autostart).contains("개발 빌드에서는"));
            // The other platforms answer from the build alone.
            for platform in [Platform::MacOs, Platform::Windows, Platform::Android] {
                let other = capabilities_for(
                    platform,
                    Observed {
                        linux_tray: Err(tray),
                        linux_autostart: Err(autostart),
                        ..observed("authorized", false)
                    },
                );
                assert_eq!(other.tray, FeatureSupport::native(platform, Feature::Tray));
                assert_eq!(
                    other.autostart,
                    FeatureSupport::native(platform, Feature::Autostart)
                );
            }
        }
        // What to do about each is said: the package to install, the GNOME
        // extension to turn on, and where login startup works.
        assert!(LINUX_TRAY_NO_LIBRARY.contains("libayatana-appindicator3-1"));
        assert!(LINUX_TRAY_NO_HOST.contains("AppIndicator"));
        assert!(LINUX_AUTOSTART_NOT_INSTALLED.contains("설치한 Rhythm"));
    }

    #[test]
    fn android_keeps_logins_in_its_own_store_when_it_opens() {
        let table = capabilities_for(Platform::Android, observed("unavailable", false));
        assert_eq!(
            table.credentials,
            FeatureSupport {
                available: true,
                supported: true,
                reason: None
            }
        );
        let closed = capabilities_for(
            Platform::Android,
            Observed {
                credential_store: Err(SECRET_SERVICE_MISSING),
                ..observed("unavailable", false)
            },
        );
        assert!(!closed.credentials.available && closed.credentials.supported);
        assert_eq!(
            reason(&closed.credentials),
            "휴대폰 앱이 Android 보안 저장소(Keystore)를 열지 못해 로그인 정보를 저장할 수 없습니다."
        );
        for linux in [SECRET_SERVICE_MISSING, SECRET_SERVICE_LOCKED] {
            assert_ne!(reason(&closed.credentials), linux);
        }
    }

    #[test]
    fn linux_keeps_logins_in_secret_service_and_says_why_it_cannot() {
        let open = capabilities_for(Platform::Linux, observed("unavailable", false));
        assert_eq!(
            open.credentials,
            FeatureSupport {
                available: true,
                supported: true,
                reason: None
            }
        );
        for closed in [SECRET_SERVICE_MISSING, SECRET_SERVICE_LOCKED] {
            let table = capabilities_for(
                Platform::Linux,
                Observed {
                    credential_store: Err(closed),
                    ..observed("unavailable", false)
                },
            );
            assert_eq!(
                table.credentials,
                FeatureSupport {
                    available: false,
                    supported: true,
                    reason: Some(closed.into())
                }
            );
            assert!(!closed.contains("개발 빌드"), "{closed}");
            assert!(closed.contains("로그인 정보와 키를 저장할 수 없습니다."));
        }
        assert!(SECRET_SERVICE_MISSING.contains("Secret Service"));
        assert!(SECRET_SERVICE_LOCKED.contains("잠겨"));
        assert_ne!(SECRET_SERVICE_MISSING, SECRET_SERVICE_LOCKED);
    }

    #[test]
    fn macos_and_windows_answer_credentials_from_the_build_alone() {
        for store in [Ok(()), Err(SECRET_SERVICE_LOCKED)] {
            for platform in [Platform::MacOs, Platform::Windows] {
                let table = capabilities_for(
                    platform,
                    Observed {
                        credential_store: store,
                        ..observed("authorized", true)
                    },
                );
                assert_eq!(
                    table.credentials,
                    FeatureSupport::native(platform, Feature::Credentials),
                    "{platform:?} {store:?}"
                );
            }
        }
    }

    #[test]
    fn only_the_phone_has_the_document_picker() {
        let phone = capabilities_for(Platform::Android, observed("authorized", false));
        assert_eq!(
            phone.document_picker,
            FeatureSupport {
                available: true,
                supported: true,
                reason: None
            }
        );
        let unloaded = capabilities_for(
            Platform::Android,
            Observed {
                document_picker: false,
                ..observed("authorized", false)
            },
        );
        assert!(!unloaded.document_picker.available && unloaded.document_picker.supported);
        assert!(reason(&unloaded.document_picker).starts_with("휴대폰 앱"));
        // The desktop's file dialogs are another way; whatever is observed.
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            for loaded in [true, false] {
                let table = capabilities_for(
                    platform,
                    Observed {
                        document_picker: loaded,
                        ..observed("authorized", true)
                    },
                );
                assert_eq!(
                    table.document_picker,
                    FeatureSupport {
                        available: false,
                        supported: false,
                        reason: Some(DOCUMENT_PICKER_DESKTOP.into())
                    },
                    "{platform:?}"
                );
            }
        }
    }

    #[test]
    fn linux_runs_local_ai_when_its_bundled_build_starts() {
        let ready = capabilities_for(Platform::Linux, observed("unavailable", false));
        assert_eq!(
            ready.local_ai,
            FeatureSupport {
                available: true,
                supported: true,
                reason: None
            }
        );
        for why in [
            unsupported_text(Platform::Linux, Feature::LocalAi).to_string(),
            "llama.cpp 실행 파일을 시작하지 못했습니다.".to_string(),
        ] {
            let missing = capabilities_for(
                Platform::Linux,
                Observed {
                    local_ai: Err(why.clone()),
                    ..observed("unavailable", false)
                },
            );
            assert_eq!(
                missing.local_ai,
                FeatureSupport {
                    available: false,
                    supported: true,
                    reason: Some(why)
                }
            );
        }
        let sentence = unsupported_text(Platform::Linux, Feature::LocalAi);
        assert!(sentence.starts_with("이 Linux 빌드에는 llama.cpp 실행 파일이"));
        assert!(!sentence.contains("개발 빌드"));
        assert!(sentence.ends_with("공지 피드의 분류와 비슷한 공지는 그대로 볼 수 있습니다."));
        // The other platforms answer from the build, whatever a check says.
        for platform in [Platform::MacOs, Platform::Windows, Platform::Android] {
            let table = capabilities_for(
                platform,
                Observed {
                    local_ai: Err("확인하지 않음".into()),
                    ..observed("authorized", true)
                },
            );
            assert_eq!(
                table.local_ai,
                FeatureSupport::native(platform, Feature::LocalAi),
                "{platform:?}"
            );
        }
    }

    #[test]
    fn the_refusal_constants_are_this_platforms_sentences() {
        let platform = Platform::CURRENT;
        assert_eq!(TRAY_UNSUPPORTED, unsupported_text(platform, Feature::Tray));
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        assert_eq!(
            AUTOSTART_UNSUPPORTED,
            unsupported_text(platform, Feature::Autostart)
        );
        assert_eq!(
            CREDENTIALS_UNSUPPORTED,
            unsupported_text(platform, Feature::Credentials)
        );
        assert_eq!(
            LOCAL_AI_UNSUPPORTED,
            unsupported_text(platform, Feature::LocalAi)
        );
    }
}
