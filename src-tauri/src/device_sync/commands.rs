//! The `device_sync_*` commands (PHASE5-PLAN §2.7; docs/SYNC.md "The
//! sync loop and the commands"): 설정 › 기기 동기화's status, 합치기, 지금
//! 동기화, 일시 중지, the conflict list and 내 값으로 되돌리기, the device
//! list and revoking a device, and 이 기기 연결 끊기 (a Rhythm 계정's
//! 로그아웃). A device joins by logging in, with [`account`]'s commands:
//! pairing with a one-space server's code (짝짓기, 새 기기 연결) is gone
//! from the app (DECISIONS U48) and stays only for the tests, which pair
//! devices with one-space servers as the server's protocol tests do. Each awaits the operation gate and takes the store lock only for
//! short reads and writes; requests go out with the store unlocked (I13),
//! only to the paired origin, and only from these commands and the loop
//! while sync is on (I1). Errors are `{ code, message, issues }` like the
//! planner's, with Korean messages that never repeat what the person typed
//! and never carry the token.
use rhythm_device_sync::wire::{self, DeviceInfo};
#[cfg(test)]
use rhythm_device_sync::{wire::PairRequest, PairingCode};
use serde::Serialize;
#[cfg(feature = "app")]
use tauri::{Emitter, Manager};

use super::account::LoginError;
use super::conflicts::{self, DeviceSyncConflict, RevertError};
use super::local_backup::{self, Reason};
use super::origin::Origin;
use super::round::{self, RoundError, Start};
#[cfg(feature = "app")]
use super::runner::Events;
use super::runner::{
    state_message, Connect, DeviceSync, DeviceSyncChanged, DeviceSyncStatus, Problem,
};
use super::token::{Token, TokenError};
#[cfg(test)]
use super::transport::pair as pair_with;
use super::transport::{Remote, RemoteError, Transport};

pub(crate) use super::round::choices::{DeviceSyncCheck, DeviceSyncPreview};
use crate::operation_gate::AdmissionLease;
use crate::storage::device_sync::SyncState;
use crate::storage::Store;
#[cfg(feature = "app")]
use crate::AppState;

/// The events the runner sends to the main window.
pub(crate) const STATUS_EVENT: &str = "device-sync://status";
pub(crate) const CHANGED_EVENT: &str = "device-sync://changed";

#[cfg(test)]
const BAD_CODE: &str = "짝짓기 코드는 서버가 보여 준 10자(예: ABCDE-FGHJK)입니다.";
const BAD_NAME: &str = "기기 이름은 64자 이내로, 줄바꿈 없이 입력해 주세요.";
const BAD_DEVICE: &str = "기기를 다시 골라 주세요.";

/// One field the request has to change, named as in the command's payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncIssue {
    pub(crate) path: &'static str,
    pub(crate) message: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) issues: Vec<DeviceSyncIssue>,
}

impl DeviceSyncError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            issues: Vec::new(),
        }
    }

    fn invalid(issues: Vec<DeviceSyncIssue>) -> Self {
        let message = match issues.as_slice() {
            [only] => only.message,
            _ => "입력값을 확인해 주세요.",
        };
        Self {
            issues,
            ..Self::new("validation_failed", message)
        }
    }

    /// Rhythm's own storage failed; the detail is logged, not shown.
    fn storage(error: String) -> Self {
        Self::new("storage", crate::storage_error(error))
    }

    fn not_paired() -> Self {
        Self::new("not_paired", "먼저 Rhythm 계정에 로그인해 주세요.")
    }

    fn wrong_state(message: &'static str) -> Self {
        Self::new("wrong_state", message)
    }

    fn problem(problem: Problem) -> Self {
        Self::new(problem.as_str(), problem.message())
    }

    fn token_store(message: &'static str) -> Self {
        Self::new("token_store", message)
    }
}

/// How a request's failure reads to the person.
fn remote_error(error: RemoteError) -> DeviceSyncError {
    use wire::ErrorCode;
    match error {
        RemoteError::Transport(_) => DeviceSyncError::new(
            "offline",
            "서버에 연결하지 못했습니다. 네트워크를 확인해 주세요.",
        ),
        RemoteError::Malformed(_) => DeviceSyncError::problem(Problem::NotAServer),
        RemoteError::Refused(code) => match code {
            ErrorCode::Unauthorized => DeviceSyncError::problem(Problem::Unauthorized),
            ErrorCode::Revoked => DeviceSyncError::new(
                "revoked",
                "이 기기의 로그인이 끊겼습니다. 다시 쓰려면 로그아웃한 뒤 다시 로그인해 주세요.",
            ),
            ErrorCode::NotFound => {
                DeviceSyncError::new("not_found", "그 기기를 서버에서 찾지 못했습니다.")
            }
            ErrorCode::UpgradeRequired => {
                DeviceSyncError::new("upgrade", "앱을 업데이트해야 동기화가 이어집니다.")
            }
            _ => DeviceSyncError::new(
                "server",
                "서버가 요청을 처리하지 못했습니다. 잠시 뒤 다시 시도해 주세요.",
            ),
        },
    }
}

async fn admitted<C: Connect>(sync: &DeviceSync<C>) -> Result<AdmissionLease, DeviceSyncError> {
    sync.gate
        .shared()
        .await
        .map_err(|message| DeviceSyncError::new("maintenance", message))
}

fn status_now<C: Connect>(sync: &DeviceSync<C>) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let status = sync.status().map_err(DeviceSyncError::storage)?;
    sync.announce_status(&status);
    Ok(status)
}

/// The paired origin and this device's token for it.
fn paired<C: Connect>(sync: &DeviceSync<C>) -> Result<(Origin, Token), DeviceSyncError> {
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    let origin = config
        .origin
        .as_deref()
        .and_then(Origin::stored)
        .ok_or_else(DeviceSyncError::not_paired)?;
    match sync.token(&origin) {
        Ok(Some(token)) => Ok((origin, token)),
        Ok(None) => Err(DeviceSyncError::problem(Problem::NoToken)),
        Err(_) => Err(no_token_store(sync)),
    }
}

/// This device cannot keep its token now; Linux's Secret Service says why
/// (missing or locked, DECISIONS D78).
fn no_token_store<C: Connect>(sync: &DeviceSync<C>) -> DeviceSyncError {
    match sync.tokens.closed_reason() {
        Some(reason) => DeviceSyncError::new(Problem::NoTokenStore.as_str(), reason),
        None => DeviceSyncError::problem(Problem::NoTokenStore),
    }
}

/// Revokes a device the server just paired, when this device cannot keep
/// it: best effort, a code is spent either way.
async fn revoke_quietly<T: Transport>(transport: &T, token: &Token, id: &str) {
    let remote = Remote {
        transport,
        token: token.expose(),
    };
    let _ = remote.revoke(id).await;
}

/// 설정 › 기기 동기화's status. Reads only this device.
pub(crate) async fn status<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    sync.status().map_err(DeviceSyncError::storage)
}

/// How a refused pairing reads, as the app said it when it paired.
#[cfg(test)]
fn pairing_error(error: RemoteError) -> DeviceSyncError {
    match error {
        RemoteError::Refused(wire::ErrorCode::PairingFailed) => DeviceSyncError::new(
            "pairing_failed",
            "짝짓기 코드가 맞지 않거나 10분이 지났습니다. 서버에서 새 코드를 받아 주세요.",
        ),
        RemoteError::Refused(wire::ErrorCode::PairingLocked) => DeviceSyncError::new(
            "pairing_locked",
            "틀린 코드가 많아 짝짓기를 잠갔습니다. 새 코드를 만든 뒤 다시 시도해 주세요.",
        ),
        other => remote_error(other),
    }
}

/// 짝짓기, the tests' way to join a one-space server (the app joins by
/// logging in, DECISIONS U48): the server's address, the pairing code it
/// showed and this device's name. The token goes to the credential store
/// only; sync stays off until 합치기, and the device is then a paired
/// device as a logged-in one is, without the account's login.
#[cfg(test)]
pub(crate) async fn pair<C: Connect>(
    sync: &DeviceSync<C>,
    origin: &str,
    code: &str,
    name: &str,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let mut issues = Vec::new();
    let origin = Origin::parse(origin)
        .map_err(|message| {
            issues.push(DeviceSyncIssue {
                path: "origin",
                message,
            })
        })
        .ok();
    let code = PairingCode::parse(code)
        .map_err(|_| {
            issues.push(DeviceSyncIssue {
                path: "code",
                message: BAD_CODE,
            })
        })
        .ok();
    let name = wire::device_name(name)
        .map_err(|_| {
            issues.push(DeviceSyncIssue {
                path: "name",
                message: BAD_NAME,
            })
        })
        .ok();
    let (Some(origin), Some(code), Some(name)) = (origin, code, name) else {
        return Err(DeviceSyncError::invalid(issues));
    };
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    if config.origin.is_some() || config.state != SyncState::Off {
        return Err(DeviceSyncError::new(
            "already_paired",
            "이미 서버와 짝지었습니다. 다른 서버와 짝지으려면 먼저 이 기기 연결을 끊어 주세요.",
        ));
    }
    if !sync.tokens.available() {
        return Err(no_token_store(sync));
    }
    let transport = sync.connect(&origin);
    let answer = pair_with(
        &transport,
        &PairRequest {
            code,
            name: name.clone(),
        },
    )
    .await
    .map_err(pairing_error)?;
    let token = Token::parse(&answer.token).filter(|_| {
        [&answer.device_id, &answer.space, &answer.epoch]
            .iter()
            .all(|id| wire::is_uuid(id))
    });
    let Some(token) = token else {
        return Err(DeviceSyncError::problem(Problem::NotAServer));
    };
    // From here the server counts this device: a failure revokes it again.
    if sync.tokens.save(origin.as_str(), &token).is_err() {
        revoke_quietly(&transport, &token, &answer.device_id).await;
        return Err(DeviceSyncError::token_store(
            "운영체제 보안 저장소에 동기화 토큰을 저장하지 못했습니다.",
        ));
    }
    let recorded = sync.with_store(|store| {
        store.device_sync_pair(origin.as_str(), &answer.space, &answer.epoch, &name)
    });
    if !matches!(recorded, Ok(true)) {
        let _ = sync.tokens.delete(origin.as_str());
        let error = match recorded {
            Err(error) => DeviceSyncError::storage(error),
            Ok(_) => DeviceSyncError::wrong_state(
                "그사이 기기 동기화 설정이 바뀌었습니다. 다시 시도해 주세요.",
            ),
        };
        revoke_quietly(&transport, &token, &answer.device_id).await;
        return Err(error);
    }
    sync.reset(Some((origin.as_str().to_owned(), Some(token.clone()))));
    // The server's clock against this device's, once (PHASE5-PLAN §2.5).
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    if let Ok(server) = remote.status().await {
        sync.note_clock(server.server_time_ms);
    }
    status_now(sync)
}

/// How a failed choice (미리 보기, 서버에 맞추기, 서버 자료로 시작, 올리기,
/// 확인) reads to the person; nothing it would have replaced was.
fn choice_error(error: RoundError) -> DeviceSyncError {
    match error {
        RoundError::NotOn(_) => DeviceSyncError::wrong_state(
            "그사이 기기 동기화 설정이 바뀌었습니다. 다시 시도해 주세요.",
        ),
        RoundError::Offline => remote_error(RemoteError::Transport(
            super::transport::TransportError::Unreachable,
        )),
        RoundError::Refused(code) => remote_error(RemoteError::Refused(code)),
        RoundError::Malformed(_) => DeviceSyncError::problem(Problem::NotAServer),
        RoundError::Busy | RoundError::Changed => DeviceSyncError::new(
            "busy",
            "그사이 자료가 계속 바뀌어 이번에는 하지 못했습니다. 잠시 뒤 다시 시도해 주세요.",
        ),
        RoundError::Stopped(reason) => {
            eprintln!("Device sync: 서버 자료 적용 거절 ({} chars)", reason.len());
            DeviceSyncError::new(
                "cannot_apply",
                "서버의 자료를 이 기기에 담을 수 없어 아무것도 바꾸지 않았습니다.",
            )
        }
        RoundError::Store(reason) => DeviceSyncError::storage(reason),
    }
}

/// Makes the local backup a choice makes first, on a blocking thread.
async fn backup_first<C: Connect>(
    sync: &DeviceSync<C>,
    reason: Reason,
) -> Result<local_backup::Made, DeviceSyncError> {
    let store = sync.store.clone();
    let root = sync.data_root().to_path_buf();
    tokio::task::spawn_blocking(move || local_backup::make(&store, &root, reason))
        .await
        .map_err(|_| DeviceSyncError::new("backup", "로컬 백업을 마치지 못했습니다."))?
        .map_err(|message| {
            DeviceSyncError::new(
                "backup",
                format!("로컬 백업을 만들지 못해 아무것도 바꾸지 않았습니다. {message}"),
            )
        })
}

/// A local backup and an adoption may meet a change made in between; then
/// the backup is made again, this many times in all.
const BACKUP_TRIES: usize = 3;

/// 합치기 미리 보기: what 합치기 would do, from the server's records and this
/// device's, before sync is on. Nothing is written.
pub(crate) async fn preview<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncPreview, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    if config.state != SyncState::Off {
        return Err(DeviceSyncError::wrong_state(
            "합치기 전에만 미리 볼 수 있습니다.",
        ));
    }
    let (origin, token) = paired(sync)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    round::preview(&sync.store, &remote)
        .await
        .map_err(choice_error)
}

/// 서버 자료로 시작 (from `off`) and 이 기기를 서버에 맞추기 (from `choose`,
/// `stopped`, `on` or `paused`): a local backup first, then this device's
/// synced records become the server's, refused when they changed after the
/// backup (I4's exception). A round follows at once: it pushes the counters
/// this device kept ahead and whatever the repair changed.
async fn replace_with_server<C: Connect>(
    sync: &DeviceSync<C>,
    start: Start,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    let (allowed, reason) = match start {
        Start::Off => (config.state == SyncState::Off, Reason::StartFromServer),
        Start::Paired => (
            matches!(
                config.state,
                SyncState::Choose | SyncState::Stopped | SyncState::On | SyncState::Paused
            ),
            Reason::MatchServer,
        ),
    };
    if !allowed {
        return Err(DeviceSyncError::wrong_state(match start {
            Start::Off => "서버 자료로 시작은 합치기 전에만 고를 수 있습니다.",
            Start::Paired => state_message(&config)
                .unwrap_or("먼저 Rhythm 계정에 로그인하고 합치기를 눌러 주세요."),
        }));
    }
    let (origin, token) = paired(sync)?;
    sync.interrupt();
    let rounds = sync.hold_rounds().await;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    let before = sync.extensions_now();
    let mut adopted = Err(RoundError::Changed);
    for _ in 0..BACKUP_TRIES {
        let made = backup_first(sync, reason).await?;
        adopted = round::adopt(&sync.store, &remote, start, Some(made.digest)).await;
        if adopted != Err(RoundError::Changed) {
            break;
        }
    }
    let outcome = adopted.map_err(choice_error)?;
    drop(rounds);
    sync.reset(Some((origin.as_str().to_owned(), Some(token))));
    sync.settle(&before, &outcome).await;
    sync.sync_once(false).await;
    sync.wake();
    status_now(sync)
}

/// 서버 자료로 시작: instead of 합치기, a paired device with sync off takes
/// the server's records after a local backup, and sync is on.
pub(crate) async fn start_from_server<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    replace_with_server(sync, Start::Off).await
}

/// 이 기기를 서버에 맞추기: after a restore here or there (`choose`), when
/// rounds cannot apply the server's records (`stopped`), or when the digest
/// check found the records apart; a local backup first.
pub(crate) async fn match_server<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    replace_with_server(sync, Start::Paired).await
}

/// 복원한 자료를 서버에 올리기 (`choose` only): the server backs up its
/// records first, this device's records are merged over them with the
/// restored side winning, and a round pushes them (docs/SYNC.md "Restoring
/// a device").
pub(crate) async fn upload_restored<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    if config.state != SyncState::Choose {
        return Err(DeviceSyncError::wrong_state(
            "백업을 복원해 고르기를 기다릴 때만 이 기기의 자료를 서버에 올릴 수 있습니다.",
        ));
    }
    let (origin, token) = paired(sync)?;
    sync.interrupt();
    let rounds = sync.hold_rounds().await;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    let before = sync.extensions_now();
    let outcome = round::upload(&sync.store, &remote)
        .await
        .map_err(|error| match error {
            // A server from before `POST /v1/backups` cannot keep what the
            // upload would replace.
            RoundError::Refused(wire::ErrorCode::NotFound) => DeviceSyncError::new(
                "server",
                "서버를 업데이트해야 복원한 자료를 올릴 수 있습니다.",
            ),
            other => choice_error(other),
        })?;
    drop(rounds);
    sync.reset(Some((origin.as_str().to_owned(), Some(token))));
    sync.settle(&before, &outcome).await;
    sync.sync_once(true).await;
    sync.wake();
    status_now(sync)
}

/// 요약값 확인: after a round (when sync is on), whether this device holds
/// exactly the server's records.
pub(crate) async fn check<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncCheck, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    if !matches!(config.state, SyncState::On | SyncState::Paused) {
        return Err(DeviceSyncError::wrong_state(
            "기기 동기화가 켜져 있거나 일시 중지일 때만 확인할 수 있습니다.",
        ));
    }
    let (origin, token) = paired(sync)?;
    if config.state == SyncState::On {
        sync.sync_once(true).await;
    }
    let _rounds = sync.hold_rounds().await;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    round::compare(&sync.store, &remote)
        .await
        .map_err(choice_error)
}

/// 합치기: turns sync on for a paired device and runs its first round,
/// which merges this device's records with the server's (an empty server
/// takes them all), after a local backup (PHASE5-PLAN §2.7). A round that
/// fails leaves sync on and the loop tries again; the status says why.
pub(crate) async fn merge<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    {
        let _change = sync.changes.lock().await;
        let config = sync
            .with_store(Store::device_sync_config)
            .map_err(DeviceSyncError::storage)?;
        if config.state != SyncState::Off {
            return Err(DeviceSyncError::wrong_state(
                "기기 동기화가 이미 켜져 있습니다.",
            ));
        }
        let (origin, token) = paired(sync)?;
        backup_first(sync, Reason::Merge).await?;
        match sync
            .with_store(|store| store.device_sync_change_state(SyncState::Off, SyncState::On))
            .map_err(DeviceSyncError::storage)?
        {
            Ok(()) => {}
            Err(_) => {
                return Err(DeviceSyncError::wrong_state(
                    "그사이 기기 동기화 설정이 바뀌었습니다. 다시 시도해 주세요.",
                ))
            }
        }
        sync.reset(Some((origin.as_str().to_owned(), Some(token))));
    }
    sync.sync_once(true).await;
    sync.wake();
    status_now(sync)
}

/// 지금 동기화: one round now, whatever the loop's wait. How it went is in
/// the status (`problem`, `message`).
pub(crate) async fn now<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    if config.state != SyncState::On {
        return Err(DeviceSyncError::wrong_state(
            state_message(&config).unwrap_or("먼저 Rhythm 계정에 로그인하고 합치기를 눌러 주세요."),
        ));
    }
    sync.sync_once(true).await;
    // The loop may be waiting out a failure's backoff: it looks again now.
    sync.wake();
    status_now(sync)
}

/// 일시 중지 (`paused`) and 다시 켜기. A paused device keeps marking its
/// changes and sends nothing.
pub(crate) async fn pause<C: Connect>(
    sync: &DeviceSync<C>,
    paused: bool,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let (from, to, refused) = if paused {
        (
            SyncState::On,
            SyncState::Paused,
            "기기 동기화가 켜져 있을 때만 일시 중지할 수 있습니다.",
        )
    } else {
        (
            SyncState::Paused,
            SyncState::On,
            "일시 중지한 기기 동기화만 다시 켤 수 있습니다.",
        )
    };
    match sync
        .with_store(|store| store.device_sync_change_state(from, to))
        .map_err(DeviceSyncError::storage)?
    {
        Ok(()) => {}
        Err(_) => return Err(DeviceSyncError::wrong_state(refused)),
    }
    if paused {
        sync.interrupt();
    } else {
        sync.reset(None);
        sync.wake();
    }
    status_now(sync)
}

/// The conflict list, newest first: its newest `limit` entries (200 when
/// the screen names none; 더 보기 asks for more).
pub(crate) async fn conflicts<C: Connect>(
    sync: &DeviceSync<C>,
    limit: Option<u32>,
) -> Result<Vec<DeviceSyncConflict>, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    list_conflicts(sync, limit)
}

fn list_conflicts<C: Connect>(
    sync: &DeviceSync<C>,
    limit: Option<u32>,
) -> Result<Vec<DeviceSyncConflict>, DeviceSyncError> {
    let limit = limit.unwrap_or(conflicts::LISTED);
    sync.with_store(|store| {
        store
            .device_sync_read(|connection| conflicts::list(connection, limit))
            .map_err(|error| error.to_string())
    })
    .map_err(DeviceSyncError::storage)
}

/// 내 값으로 되돌리기: entry `id`'s value becomes this device's again, as a
/// new change the next round pushes. Answers the list as [`conflicts`]
/// reads it with `limit`.
pub(crate) async fn revert_conflict<C: Connect>(
    sync: &DeviceSync<C>,
    id: i64,
    limit: Option<u32>,
) -> Result<Vec<DeviceSyncConflict>, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let reverted = sync
        .with_store(|store| {
            let offset = store.device_sync_server_offset();
            Ok(store.device_sync_write(|unit| conflicts::revert(unit, id, offset)))
        })
        .map_err(DeviceSyncError::storage)?;
    match reverted {
        Ok(()) => {}
        Err(RevertError::NotFound) => {
            return Err(DeviceSyncError::new(
                "not_found",
                "그 충돌 기록을 찾지 못했습니다. 목록을 다시 불러와 주세요.",
            ))
        }
        Err(RevertError::Reverted) => {
            return Err(DeviceSyncError::new(
                "cannot_revert",
                "이미 내 값으로 되돌렸습니다.",
            ))
        }
        Err(RevertError::Deleted) => {
            return Err(DeviceSyncError::new(
                "cannot_revert",
                "다른 기기에서 지운 항목은 되살리지 않습니다.",
            ))
        }
        Err(RevertError::Gone) => {
            return Err(DeviceSyncError::new(
                "cannot_revert",
                "이 기기에 그 항목이 없어 되돌릴 수 없습니다.",
            ))
        }
        Err(RevertError::Refused(reason)) => {
            eprintln!("Device sync: 되돌리기 거절 ({} chars)", reason.len());
            return Err(DeviceSyncError::new(
                "cannot_revert",
                "되돌리면 다른 일정이나 자료와 맞지 않아 되돌리지 못했습니다.",
            ));
        }
        Err(RevertError::Store(error)) => return Err(DeviceSyncError::storage(error)),
    }
    sync.announce_changed(&DeviceSyncChanged {
        pulled: 0,
        written: 1,
        pushed: 0,
        conflicts: 0,
        replan: Vec::new(),
        overlapping_terms: Vec::new(),
    });
    sync.wake();
    let _ = status_now(sync);
    list_conflicts(sync, limit)
}

/// A paired device, as the device list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncDevice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) paired_at: String,
    pub(crate) last_seen_at: String,
    pub(crate) revoked_at: Option<String>,
    /// This device.
    pub(crate) current: bool,
}

fn time(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn device(info: DeviceInfo) -> DeviceSyncDevice {
    DeviceSyncDevice {
        id: info.id,
        name: info.name,
        paired_at: time(info.created_at_ms),
        last_seen_at: time(info.last_seen_at_ms),
        revoked_at: info.revoked_at_ms.map(time),
        current: info.current,
    }
}

/// The server's devices, revoked ones too, oldest first.
pub(crate) async fn devices<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<Vec<DeviceSyncDevice>, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let (origin, token) = paired(sync)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    let list = remote.devices().await.map_err(remote_error)?;
    Ok(list.into_iter().map(device).collect())
}

/// A code that pairs the next device with a one-space server (새 기기
/// 연결, the tests' only), shown as `ABCDE-FGHJK`, and when it stops
/// working (ten minutes on).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncPairingCode {
    pub(crate) code: String,
    pub(crate) expires_at: String,
}

/// 새 기기 연결 on a one-space server (the tests'; the app has none).
#[cfg(test)]
pub(crate) async fn new_pairing_code<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncPairingCode, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let (origin, token) = paired(sync)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    let code = remote.new_pairing_code().await.map_err(remote_error)?;
    Ok(DeviceSyncPairingCode {
        code: code.code.grouped(),
        expires_at: time(code.expires_at_ms),
    })
}

/// Revokes another device from the list; this device leaves with
/// [`disconnect`].
pub(crate) async fn revoke_device<C: Connect>(
    sync: &DeviceSync<C>,
    id: &str,
) -> Result<Vec<DeviceSyncDevice>, DeviceSyncError> {
    if !wire::is_uuid(id) {
        return Err(DeviceSyncError::invalid(vec![DeviceSyncIssue {
            path: "id",
            message: BAD_DEVICE,
        }]));
    }
    let _lease = admitted(sync).await?;
    let (origin, token) = paired(sync)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    let list = remote.devices().await.map_err(remote_error)?;
    match list.iter().find(|device| device.id == id) {
        None => {
            return Err(remote_error(RemoteError::Refused(
                wire::ErrorCode::NotFound,
            )))
        }
        Some(device) if device.current => {
            return Err(DeviceSyncError::new(
                "this_device",
                "이 기기는 로그아웃으로 끊어 주세요.",
            ))
        }
        Some(_) => {}
    }
    remote.revoke(id).await.map_err(remote_error)?;
    let list = remote.devices().await.map_err(remote_error)?;
    Ok(list.into_iter().map(device).collect())
}

/// 이 기기 연결 끊기 (and 로그아웃 of a Rhythm 계정): the server revokes this
/// device's token when it can be reached (the device leaves anyway), the
/// token and an account's login (its account key) leave the OS credential
/// store, and sync's triggers, marks, conflict log and cursor go. The shadow
/// and the parked records stay with the server space and epoch they came
/// from, the base a later 합치기 with that space merges three ways from
/// (DECISIONS D66); nothing reads them for a request. Every record stays,
/// here and on the server.
pub(crate) async fn disconnect<C: Connect>(
    sync: &DeviceSync<C>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let _lease = admitted(sync).await?;
    let _change = sync.changes.lock().await;
    let config = sync
        .with_store(Store::device_sync_config)
        .map_err(DeviceSyncError::storage)?;
    let Some(origin_text) = config.origin.clone() else {
        return status_now(sync);
    };
    sync.interrupt();
    let _rounds = sync.hold_rounds().await;
    let origin = Origin::stored(&origin_text);
    if let (Some(origin), false) = (&origin, config.state == SyncState::Revoked) {
        if let Ok(Some(token)) = sync.token(origin) {
            let transport = sync.connect(origin);
            let remote = Remote {
                transport: &transport,
                token: token.expose(),
            };
            // Unreachable, or revoked already: the device leaves anyway.
            if let Ok(list) = remote.devices().await {
                if let Some(me) = list
                    .iter()
                    .find(|device| device.current && device.revoked_at_ms.is_none())
                {
                    let _ = remote.revoke(&me.id).await;
                }
            }
        }
    }
    match sync.tokens.delete(&origin_text) {
        Ok(()) | Err(TokenError::Unavailable) => {}
        Err(TokenError::Failed) => {
            return Err(DeviceSyncError::token_store(
                "운영체제 보안 저장소에서 동기화 토큰을 지우지 못했습니다. 다시 시도해 주세요.",
            ))
        }
    }
    // A Rhythm 계정's login (로그아웃): the account key goes with the token.
    match sync.logins.delete(&origin_text) {
        Ok(()) | Err(LoginError::Unavailable) => {}
        Err(LoginError::Failed) => {
            return Err(DeviceSyncError::token_store(
                "운영체제 보안 저장소에서 계정 열쇠를 지우지 못했습니다. 다시 시도해 주세요.",
            ))
        }
    }
    sync.with_store(Store::device_sync_disconnect)
        .map_err(DeviceSyncError::storage)?;
    sync.reset(None);
    status_now(sync)
}

/// The runner's events, as the main window hears them.
#[cfg(feature = "app")]
pub(crate) struct AppEvents(pub(crate) tauri::AppHandle);

#[cfg(feature = "app")]
impl Events for AppEvents {
    fn status(&self, status: &DeviceSyncStatus) {
        let _ = self.0.emit(STATUS_EVENT, status);
    }

    fn changed(&self, changed: &DeviceSyncChanged) {
        let _ = self.0.emit(CHANGED_EVENT, changed);
    }

    fn extensions(&self, store: &Store) -> Vec<(String, bool)> {
        self.0
            .try_state::<AppState>()
            .and_then(|state| state.registry.list(store).ok())
            .map(|list| {
                list.into_iter()
                    .map(|extension| (extension.id.to_owned(), extension.enabled))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn turned_off(&self, _store: &Store, ids: &[String]) {
        if let Some(state) = self.0.try_state::<AppState>() {
            for id in ids {
                state.registry.stop_work(id);
            }
        }
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_status(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    status(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_merge(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    merge(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_preview(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncPreview, DeviceSyncError> {
    preview(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_start_from_server(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    start_from_server(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_match_server(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    match_server(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_upload_restored(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    upload_restored(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_check(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncCheck, DeviceSyncError> {
    check(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_now(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    now(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_pause(
    state: tauri::State<'_, AppState>,
    paused: bool,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    pause(&state.device_sync, paused).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_conflicts(
    state: tauri::State<'_, AppState>,
    limit: Option<u32>,
) -> Result<Vec<DeviceSyncConflict>, DeviceSyncError> {
    conflicts(&state.device_sync, limit).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_revert_conflict(
    state: tauri::State<'_, AppState>,
    id: i64,
    limit: Option<u32>,
) -> Result<Vec<DeviceSyncConflict>, DeviceSyncError> {
    revert_conflict(&state.device_sync, id, limit).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_devices(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<DeviceSyncDevice>, DeviceSyncError> {
    devices(&state.device_sync).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_revoke_device(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Vec<DeviceSyncDevice>, DeviceSyncError> {
    revoke_device(&state.device_sync, &id).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_disconnect(
    state: tauri::State<'_, AppState>,
) -> Result<DeviceSyncStatus, DeviceSyncError> {
    let status = disconnect(&state.device_sync).await?;
    // A phone's server push goes with the account (its token and push keys).
    #[cfg(target_os = "android")]
    super::push_android::logged_out().await;
    Ok(status)
}

pub(crate) mod account;
#[cfg(test)]
mod choice_tests;
pub(crate) mod push;
#[cfg(any(feature = "app", test))]
pub(crate) mod server_alerts;
#[cfg(test)]
mod tests;
