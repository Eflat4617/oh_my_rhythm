//! Rhythm 계정's commands (PHASE8-PLAN §2.3, §2.8; DECISIONS D85): 로그인,
//! 초대 코드로 시작, 비밀번호 바꾸기, 서버에서 열쇠 지우기 and 열쇠 보내기.
//! 로그아웃 is 이 기기 연결 끊기 ([`super::disconnect`]), which deletes the
//! login with the token and keeps the base of a later 합치기 (DECISIONS D66).
//!
//! A login is how a device joins (DECISIONS U48: pairing with a code is
//! gone): the server's origin, space and epoch saved
//! (`Store::device_sync_pair`), the token in the credential store and sync
//! off until 합치기 or 서버 자료로 시작; the runner, the rounds and the
//! choices are those of any paired device. What is the account's own is how
//! the device gets its token, and the account key (AK) it keeps beside it (`device_sync/account/`): the password stays
//! here, Argon2id runs on a blocking thread (64 MiB; about a second, a phone
//! included) and only `auth` leaves; the AK goes to the credential store
//! only, never into SQLite, a backup, a log, an error or an answer (I10).
//!
//! The account's sealed secrets are [`secrets`]: the task that hands the
//! server the school login (B35) calls them.
use rhythm_device_sync::account::{self, AccountKey, Derived, Kdf, Salt};
use rhythm_device_sync::wire::{
    self, ErrorCode, KeySupply, LoggedIn, LoginParamsRequest, LoginRequest, PasswordChange,
    RedeemRequest,
};
use rhythm_device_sync::PairingCode;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use super::{
    admitted, no_token_store, paired, remote_error, revoke_quietly, status_now, DeviceSyncError,
    DeviceSyncIssue, BAD_NAME,
};
use crate::device_sync::account::{crypto, Login, LoginError};
use crate::device_sync::origin::Origin;
use crate::device_sync::runner::{Connect, DeviceSync, DeviceSyncStatus, Problem};
use crate::device_sync::token::Token;
use crate::device_sync::transport::{self, Remote, RemoteError, Transport};
use crate::storage::device_sync::{SyncConfig, SyncState};
use crate::storage::Store;
#[cfg(feature = "app")]
use crate::AppState;

const BAD_ACCOUNT: &str =
    "아이디는 3~32자의 영문 소문자, 숫자, 점(.), 밑줄(_), 붙임표(-)로 입력해 주세요.";
const NO_PASSWORD: &str = "비밀번호를 입력해 주세요.";
const LONG_PASSWORD: &str = "비밀번호는 256자 이내로 입력해 주세요.";
const SHORT_PASSWORD: &str = "새 비밀번호는 10자 이상으로 정해 주세요.";
const BAD_INVITE: &str = "초대 코드는 운영자가 알려 준 10자(예: ABCDE-FGHJK)입니다.";
const WRONG_PASSWORD: &str = "지금 비밀번호가 맞지 않습니다.";

/// The longest password, in characters.
const MAX_PASSWORD_CHARS: usize = 256;
/// The shortest new password, in characters.
const MIN_NEW_PASSWORD_CHARS: usize = 10;

/// How an account server's refusal reads to the person; the rest as
/// every command's do.
fn account_error(error: RemoteError) -> DeviceSyncError {
    let RemoteError::Refused(code) = error else {
        return remote_error(error);
    };
    match code {
        ErrorCode::LoginFailed => {
            DeviceSyncError::new(
                "login_failed",
                "아이디나 비밀번호가 맞지 않습니다. 아직 초대 코드로 시작하지 않았거나 운영자가 꺼 둔 계정일 수도 있습니다.",
            )
        }
        ErrorCode::LoginLocked => DeviceSyncError::new(
            "login_locked",
            "로그인에 여러 번 실패해 잠시 막았습니다. 잠시 뒤에 다시 시도해 주세요.",
        ),
        ErrorCode::InviteFailed => DeviceSyncError::new(
            "invite_failed",
            "초대 코드가 맞지 않거나, 이미 썼거나, 7일이 지났습니다. 아이디와 초대 코드를 확인해 주세요.",
        ),
        ErrorCode::InviteLocked => DeviceSyncError::new(
            "invite_locked",
            "틀린 초대 코드가 많아 막았습니다. 운영자에게 새 초대 코드를 받아 주세요.",
        ),
        ErrorCode::RateLimited => DeviceSyncError::new(
            "rate_limited",
            "요청이 너무 많습니다. 잠시 뒤에 다시 시도해 주세요.",
        ),
        ErrorCode::AccountDisabled => {
            DeviceSyncError::new("account_disabled", "운영자가 이 계정을 꺼 두었습니다.")
        }
        ErrorCode::KeyMismatch => key_mismatch(),
        // A one-space server has no account routes (a development build's
        // stand-in for the account server may name one).
        ErrorCode::NotFound => DeviceSyncError::new(
            "not_account_server",
            "이 서버는 Rhythm 계정을 받지 않습니다.",
        ),
        other => remote_error(RemoteError::Refused(other)),
    }
}

fn key_mismatch() -> DeviceSyncError {
    DeviceSyncError::new(
        "key_mismatch",
        "이 기기의 계정 열쇠가 서버의 것과 다릅니다. 로그아웃한 뒤 다시 로그인해 주세요.",
    )
}

fn key_unreadable() -> DeviceSyncError {
    DeviceSyncError::new(
        "key_unreadable",
        "서버가 준 계정 열쇠를 이 비밀번호로 열지 못했습니다. 운영자에게 알려 주세요.",
    )
}

fn already_joined() -> DeviceSyncError {
    DeviceSyncError::new(
        "already_paired",
        "이미 Rhythm 계정에 로그인했습니다. 다른 계정으로 로그인하려면 먼저 로그아웃해 주세요.",
    )
}

pub(super) fn not_logged_in() -> DeviceSyncError {
    DeviceSyncError::new(
        "not_logged_in",
        "Rhythm 계정으로 로그인한 기기에서만 할 수 있습니다.",
    )
}

fn no_random() -> DeviceSyncError {
    DeviceSyncError::new(
        "crypto",
        "열쇠를 만들지 못했습니다. 잠시 뒤에 다시 시도해 주세요.",
    )
}

fn changed_meanwhile() -> DeviceSyncError {
    DeviceSyncError::wrong_state("그사이 기기 동기화 설정이 바뀌었습니다. 다시 시도해 주세요.")
}

fn issue(issues: &mut Vec<DeviceSyncIssue>, path: &'static str, message: &'static str) {
    issues.push(DeviceSyncIssue { path, message });
}

fn read_origin(text: &str, issues: &mut Vec<DeviceSyncIssue>) -> Option<Origin> {
    Origin::parse(text)
        .map_err(|message| issue(issues, "origin", message))
        .ok()
}

/// The account name in its canonical form (trimmed, lowercase).
fn read_account(text: &str, issues: &mut Vec<DeviceSyncIssue>) -> Option<String> {
    account::account_name(text)
        .map_err(|_| issue(issues, "account", BAD_ACCOUNT))
        .ok()
}

fn read_device_name(text: &str, issues: &mut Vec<DeviceSyncIssue>) -> Option<String> {
    wire::device_name(text)
        .map_err(|_| issue(issues, "name", BAD_NAME))
        .ok()
}

/// A password as typed: never trimmed; what is derived from is the UTF-8 of
/// its Unicode NFC form ([`nfc`]), so a keyboard that gives 한글 as
/// decomposed jamo derives what another derives from the composed
/// syllables. Its length is counted in that form too.
fn check_password(
    text: &str,
    path: &'static str,
    new: bool,
    issues: &mut Vec<DeviceSyncIssue>,
) -> bool {
    let chars = text.nfc().count();
    let problem = if chars == 0 {
        Some(NO_PASSWORD)
    } else if chars > MAX_PASSWORD_CHARS {
        Some(LONG_PASSWORD)
    } else if new && chars < MIN_NEW_PASSWORD_CHARS {
        Some(SHORT_PASSWORD)
    } else {
        None
    };
    problem
        .map(|message| issue(issues, path, message))
        .is_none()
}

/// The platform a login names (`linux`, `macos`, `windows`, `android`).
fn platform() -> String {
    std::env::consts::OS.to_owned()
}

/// Argon2id on a blocking thread: 64 MiB and about a second, never on the
/// thread that answers the screen.
async fn derive(
    password: Zeroizing<String>,
    salt: Salt,
    kdf: Kdf,
) -> Result<Derived, DeviceSyncError> {
    let failed = || {
        DeviceSyncError::new(
            "derivation",
            "비밀번호에서 열쇠를 만들지 못했습니다. 다시 시도해 주세요.",
        )
    };
    let password = nfc(&password);
    tokio::task::spawn_blocking(move || account::derive(password.as_bytes(), &salt, &kdf))
        .await
        .map_err(|_| failed())?
        .map_err(|_| failed())
}

/// The password every device derives from: its Unicode NFC form (F2a). An
/// ASCII password, and any already composed, stays as typed byte for byte,
/// so an account made before derives what it did.
fn nfc(password: &str) -> Zeroizing<String> {
    Zeroizing::new(password.nfc().collect())
}

/// The parameters a server names must be the ones this app derives with: a
/// later app may know dearer ones.
fn known_kdf(kdf: &Kdf) -> Result<(), DeviceSyncError> {
    if kdf.is_current() {
        Ok(())
    } else {
        Err(DeviceSyncError::new(
            "upgrade",
            "앱을 업데이트해야 이 계정에 로그인할 수 있습니다.",
        ))
    }
}

fn config<C: Connect>(sync: &DeviceSync<C>) -> Result<SyncConfig, DeviceSyncError> {
    sync.with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)
}

/// Both items a login keeps can be kept here.
fn stores_open<C: Connect>(sync: &DeviceSync<C>) -> Result<(), DeviceSyncError> {
    if sync.tokens.available() && sync.logins.available() {
        Ok(())
    } else {
        Err(no_token_store(sync))
    }
}

/// The paired origin, its token and the login of a logged-in device.
fn logged_in<C: Connect>(sync: &DeviceSync<C>) -> Result<(Origin, Token, Login), DeviceSyncError> {
    let (origin, token) = paired(sync)?;
    match sync.login(&origin) {
        Ok(Some(login)) => Ok((origin, token, login)),
        Ok(None) => Err(not_logged_in()),
        Err(_) => Err(no_token_store(sync)),
    }
}

/// The new device's token, when the answer reads as an account server's.
fn token_of(answer: &LoggedIn) -> Option<Token> {
    let ids = [
        &answer.account,
        &answer.device_id,
        &answer.space,
        &answer.epoch,
    ];
    let canonical = account::account_name(&answer.name).is_ok_and(|name| name == answer.name);
    Token::parse(&answer.token).filter(|_| canonical && ids.iter().all(|id| wire::is_uuid(id)))
}

/// A device not paired yet takes the login: the token and the login go to
/// the credential store, the pairing to the profile, sync stays off. From
/// the login on the server counts this device, so a failure revokes it
/// again.
async fn join<C: Connect, T: Transport>(
    sync: &DeviceSync<C>,
    transport: &T,
    origin: &Origin,
    answer: &LoggedIn,
    token: Token,
    key: AccountKey,
    name: &str,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    if key.commit() != answer.key_commit {
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(key_unreadable());
    }
    if sync.tokens.save(origin.as_str(), &token).is_err() {
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(DeviceSyncError::token_store(
            "운영체제 보안 저장소에 동기화 토큰을 저장하지 못했습니다.",
        ));
    }
    let login = Login {
        key,
        account: answer.account.clone(),
        name: answer.name.clone(),
        key_version: answer.key_version,
        supply: true,
    };
    if sync.logins.save(origin.as_str(), &login).is_err() {
        let _ = sync.tokens.delete(origin.as_str());
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(DeviceSyncError::token_store(
            "운영체제 보안 저장소에 계정 열쇠를 저장하지 못했습니다.",
        ));
    }
    let recorded = sync.with_store(|store| {
        store.device_sync_pair(origin.as_str(), &answer.space, &answer.epoch, name)
    });
    if !matches!(recorded, Ok(true)) {
        let _ = sync.logins.delete(origin.as_str());
        let _ = sync.tokens.delete(origin.as_str());
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(match recorded {
            Err(error) => DeviceSyncError::storage(error),
            Ok(_) => changed_meanwhile(),
        });
    }
    sync.reset(Some((origin.as_str().to_owned(), Some(token.clone()))));
    sync.remember_login(origin, Some(login));
    // The server's clock against this device's, once (PHASE5-PLAN §2.5), and
    // whether the account's core holds the key; the runner supplies it once
    // sync is on.
    let remote = Remote {
        transport,
        token: token.expose(),
    };
    if let Ok(server) = remote.account_status().await {
        sync.note_clock(server.status.server_time_ms);
        sync.note_key(server.key, false);
    }
    status_now(sync)
}

/// 로그인: the server's address, the account's name (아이디), the password
/// and this device's name. Only `auth` leaves the device; the account key
/// the server kept wrapped opens here and goes to the credential store with
/// the token. Sync stays off until 합치기 or 서버 자료로 시작.
pub(crate) async fn login<C: Connect>(
    sync: &DeviceSync<C>,
    origin: &str,
    account: &str,
    password: String,
    name: &str,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let password = Zeroizing::new(password);
    let mut issues = Vec::new();
    let origin = read_origin(origin, &mut issues);
    let account = read_account(account, &mut issues);
    check_password(&password, "password", false, &mut issues);
    let name = read_device_name(name, &mut issues);
    let (Some(origin), Some(account), Some(name), true) =
        (origin, account, name, issues.is_empty())
    else {
        return Err(DeviceSyncError::invalid(issues));
    };
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let config = config(sync)?;
    if config.origin.is_some() || config.state != SyncState::Off {
        return Err(already_joined());
    }
    stores_open(sync)?;
    let transport = sync.connect(&origin);
    let params = transport::login_params(
        &transport,
        &LoginParamsRequest {
            name: account.clone(),
        },
    )
    .await
    .map_err(account_error)?;
    known_kdf(&params.kdf)?;
    let derived = derive(password, params.salt, params.kdf).await?;
    let answer = transport::login(
        &transport,
        &LoginRequest {
            name: account,
            auth: derived.auth.clone(),
            device_name: name.clone(),
            platform: platform(),
        },
    )
    .await
    .map_err(account_error)?;
    let Some(token) = token_of(&answer) else {
        return Err(DeviceSyncError::problem(Problem::NotAServer));
    };
    let Ok(key) = crypto::unwrap(&derived.unlock, &answer.name, &answer.wrapped_key) else {
        revoke_quietly(&transport, &token, &answer.device_id).await;
        return Err(key_unreadable());
    };
    join(sync, &transport, &origin, &answer, token, key, &name).await
}

/// 초대 코드로 시작: the operator's invitation, the account's name and the
/// password the person sets here. On a device not paired yet, the account
/// key is new: a first invitation sets it; a reset one (`account invite
/// --reset`) replaces the account's, and the server drops the secrets sealed
/// under the old one and the account's other devices. On a device logged in
/// to that account the key stays: the reset sets the new password over it,
/// and the secrets and other devices stay (PHASE8-PLAN §2.3 "잊음").
pub(crate) async fn redeem<C: Connect>(
    sync: &DeviceSync<C>,
    origin: &str,
    account: &str,
    code: &str,
    password: String,
    name: &str,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let password = Zeroizing::new(password);
    let mut issues = Vec::new();
    let origin = read_origin(origin, &mut issues);
    let account = read_account(account, &mut issues);
    let code = PairingCode::parse(code)
        .map_err(|_| issue(&mut issues, "code", BAD_INVITE))
        .ok();
    check_password(&password, "password", true, &mut issues);
    let name = read_device_name(name, &mut issues);
    let (Some(origin), Some(account), Some(code), Some(name), true) =
        (origin, account, code, name, issues.is_empty())
    else {
        return Err(DeviceSyncError::invalid(issues));
    };
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let config = config(sync)?;
    let kept = match config.origin.as_deref() {
        None if config.state == SyncState::Off => None,
        Some(paired) if paired == origin.as_str() && config.state != SyncState::Revoked => {
            match (sync.login(&origin), sync.token(&origin)) {
                (Ok(Some(login)), Ok(Some(token))) if login.name == account => Some((login, token)),
                _ => return Err(already_joined()),
            }
        }
        _ => return Err(already_joined()),
    };
    stores_open(sync)?;
    let salt = crypto::new_salt().map_err(|_| no_random())?;
    let key = match &kept {
        Some((login, _)) => login.key.clone(),
        None => crypto::new_key().map_err(|_| no_random())?,
    };
    let derived = derive(password, salt, Kdf::CURRENT).await?;
    let wrapped_key = crypto::wrap(&derived.unlock, &account, &key).map_err(|_| no_random())?;
    let transport = sync.connect(&origin);
    let answer = transport::redeem(
        &transport,
        &RedeemRequest {
            name: account,
            code,
            salt,
            kdf: Kdf::CURRENT,
            auth: derived.auth.clone(),
            wrapped_key,
            key_commit: key.commit(),
            device_name: name.clone(),
            platform: platform(),
        },
    )
    .await
    .map_err(account_error)?;
    let Some(token) = token_of(&answer) else {
        return Err(DeviceSyncError::problem(Problem::NotAServer));
    };
    match kept {
        None => join(sync, &transport, &origin, &answer, token, key, &name).await,
        Some((login, old)) => rejoin(sync, &transport, &origin, &answer, token, login, old).await,
    }
}

/// A reset invitation redeemed on a device logged in to the account: the
/// pairing stays, the device takes the new entry's token, and its old entry
/// is revoked (best effort).
async fn rejoin<C: Connect, T: Transport>(
    sync: &DeviceSync<C>,
    transport: &T,
    origin: &Origin,
    answer: &LoggedIn,
    token: Token,
    login: Login,
    old: Token,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    if answer.account != login.account || answer.key_commit != login.key.commit() {
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(key_mismatch());
    }
    sync.interrupt();
    let rounds = sync.hold_rounds().await;
    if sync.tokens.save(origin.as_str(), &token).is_err() {
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(DeviceSyncError::token_store(
            "운영체제 보안 저장소에 동기화 토큰을 저장하지 못했습니다.",
        ));
    }
    let login = Login {
        key_version: answer.key_version,
        ..login
    };
    if sync.logins.save(origin.as_str(), &login).is_err() {
        let _ = sync.tokens.save(origin.as_str(), &old);
        revoke_quietly(transport, &token, &answer.device_id).await;
        return Err(DeviceSyncError::token_store(
            "운영체제 보안 저장소에 계정 열쇠를 저장하지 못했습니다.",
        ));
    }
    let remote = Remote {
        transport,
        token: old.expose(),
    };
    if let Ok(list) = remote.devices().await {
        if let Some(me) = list
            .iter()
            .find(|device| device.current && device.revoked_at_ms.is_none())
        {
            let _ = remote.revoke(&me.id).await;
        }
    }
    drop(rounds);
    sync.reset(Some((origin.as_str().to_owned(), Some(token))));
    sync.remember_login(origin, Some(login));
    sync.wake();
    status_now(sync)
}

/// 비밀번호 바꾸기, on a logged-in device: the current password's `auth`
/// and the new password's salt, `auth` and wrapped key, at once. The
/// account key stays, so other devices and the secrets are untouched; a
/// wrong current password counts as a failed login.
pub(crate) async fn change_password<C: Connect>(
    sync: &DeviceSync<C>,
    current: String,
    password: String,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let current = Zeroizing::new(current);
    let password = Zeroizing::new(password);
    let mut issues = Vec::new();
    check_password(&current, "current", false, &mut issues);
    check_password(&password, "password", true, &mut issues);
    if !issues.is_empty() {
        return Err(DeviceSyncError::invalid(issues));
    }
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let (origin, token, login) = logged_in(sync)?;
    let transport = sync.connect(&origin);
    let params = transport::login_params(
        &transport,
        &LoginParamsRequest {
            name: login.name.clone(),
        },
    )
    .await
    .map_err(account_error)?;
    known_kdf(&params.kdf)?;
    let now = derive(current, params.salt, params.kdf).await?;
    let salt = crypto::new_salt().map_err(|_| no_random())?;
    let next = derive(password, salt, Kdf::CURRENT).await?;
    let wrapped_key =
        crypto::wrap(&next.unlock, &login.name, &login.key).map_err(|_| no_random())?;
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    remote
        .change_password(&PasswordChange {
            auth: now.auth.clone(),
            salt,
            kdf: Kdf::CURRENT,
            new_auth: next.auth.clone(),
            wrapped_key,
        })
        .await
        .map_err(|error| match error {
            RemoteError::Refused(ErrorCode::LoginFailed) => DeviceSyncError {
                issues: vec![DeviceSyncIssue {
                    path: "current",
                    message: WRONG_PASSWORD,
                }],
                ..DeviceSyncError::new("wrong_password", WRONG_PASSWORD)
            },
            other => account_error(other),
        })?;
    status_now(sync)
}

/// Saves the login with this device supplying the key or not.
fn set_supply<C: Connect>(
    sync: &DeviceSync<C>,
    origin: &Origin,
    login: Login,
    supply: bool,
) -> Result<(), DeviceSyncError> {
    let login = Login { supply, ..login };
    match sync.logins.save(origin.as_str(), &login) {
        Ok(()) => {
            sync.remember_login(origin, Some(login));
            Ok(())
        }
        Err(LoginError::Unavailable) => Err(no_token_store(sync)),
        Err(LoginError::Failed) => Err(DeviceSyncError::token_store(
            "운영체제 보안 저장소의 계정 열쇠를 고치지 못했습니다. 다시 시도해 주세요.",
        )),
    }
}

/// 서버에서 열쇠 지우기: the account's core drops the account key, so work
/// that needs the account's secrets waits, and this device stops sending the
/// key until 열쇠 보내기. Other logged-in devices still send it when they
/// sync (PHASE8-PLAN §2.3 "열쇠 공급").
pub(crate) async fn forget_key<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let (origin, token, login) = logged_in(sync)?;
    // No round supplies the key between the server forgetting it and this
    // device stopping.
    sync.interrupt();
    let _rounds = sync.hold_rounds().await;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    let answer = remote.forget_key().await.map_err(account_error)?;
    sync.note_key(answer.key, false);
    // The server keeps it forgotten for the whole account.
    sync.note_heard_key(answer.key, true);
    set_supply(sync, &origin, login, false)?;
    sync.wake();
    status_now(sync)
}

/// 열쇠 보내기: this device sends the account key now, and again whenever the
/// account's core needs it while sync is on.
pub(crate) async fn supply_key<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let (origin, token, login) = logged_in(sync)?;
    let key = login.key.clone();
    set_supply(sync, &origin, login, true)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    // The person pressed 열쇠 보내기: the account takes keys again, whoever
    // asked the server to forget it.
    match remote.supply_key(&KeySupply { key, resume: true }).await {
        Ok(answer) => {
            sync.note_key(answer.key, false);
            sync.note_heard_key(answer.key, false);
        }
        Err(RemoteError::Refused(ErrorCode::KeyMismatch)) => {
            sync.note_key(wire::KeyState::Needed, true);
            let _ = status_now(sync);
            return Err(key_mismatch());
        }
        Err(error) => return Err(account_error(error)),
    }
    status_now(sync)
}

/// The account server a device not logged in joins (DECISIONS U48): the
/// one written in the source, or a development build's stand-in.
#[cfg(any(test, feature = "app"))]
pub(super) fn account_server<C: Connect>(sync: &DeviceSync<C>) -> Result<Origin, DeviceSyncError> {
    crate::device_sync::origin::account_server(sync.data_root())
        .map_err(|message| DeviceSyncError::new("validation_failed", message))
}

/// Where an invitation goes: the server this device is logged in to (a
/// reset invitation taken here keeps its account key), else the account
/// server.
#[cfg(any(test, feature = "app"))]
fn redeem_origin<C: Connect>(sync: &DeviceSync<C>) -> Result<String, DeviceSyncError> {
    match config(sync)?.origin {
        Some(origin) => Ok(origin),
        None => account_server(sync).map(|origin| origin.as_str().to_owned()),
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_account_login(
    state: tauri::State<'_, AppState>,
    account: String,
    password: String,
    name: String,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let origin = account_server(&state.device_sync)?;
    login(
        &state.device_sync,
        origin.as_str(),
        &account,
        password,
        &name,
    )
    .await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_account_redeem(
    state: tauri::State<'_, AppState>,
    account: String,
    code: String,
    password: String,
    name: String,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let origin = redeem_origin(&state.device_sync)?;
    redeem(
        &state.device_sync,
        &origin,
        &account,
        &code,
        password,
        &name,
    )
    .await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_account_change_password(
    state: tauri::State<'_, AppState>,
    current: String,
    password: String,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    change_password(&state.device_sync, current, password).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_account_forget_key(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    forget_key(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_account_supply_key(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    supply_key(&state.device_sync).await
}

pub(crate) mod secrets;
#[cfg(test)]
mod tests;
