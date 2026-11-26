//! A logged-in device's sealed secrets on the account server (PHASE8-PLAN
//! §2.3; `POST /v1/secrets`, `GET /v1/secrets`, `POST /v1/secrets:delete`):
//! the value is sealed here under the account key (`account/secret.rs`) and
//! never leaves the device unsealed; the server keeps the ciphertext and only
//! the account's core opens it. Devices never read a ciphertext back: the
//! list names the secrets and when they were put. 사이버캠퍼스's 로그인을
//! 서버에 맡기기 calls these (`archive::cybercampus::server`); the AI 도우미's
//! key on the server is the operator's shared one, not an account's
//! (DECISIONS U43). The caller holds the operation gate's lease: a second
//! shared lease taken while maintenance waits would never come.
#![cfg_attr(
    not(any(test, feature = "app")),
    allow(dead_code, reason = "a device's 사이버캠퍼스 commands call them")
)]

use rhythm_device_sync::account;
use rhythm_device_sync::wire::{SecretInfo, SecretName, SecretPut};

use super::super::{DeviceSyncError, DeviceSyncIssue};
use super::{account_error, logged_in};
use crate::device_sync::account::secret;
use crate::device_sync::runner::{Connect, DeviceSync};
use crate::device_sync::transport::Remote;
use crate::operation_gate::AdmissionLease;

fn name_of(name: &str) -> Result<String, DeviceSyncError> {
    account::secret_name(name).map_err(|_| {
        DeviceSyncError::invalid(vec![DeviceSyncIssue {
            path: "name",
            message: "비밀의 이름이 올바르지 않습니다.",
        }])
    })
}

/// Seals `value` under the account key as the secret `name`
/// (`cybercampus`, `assistant:<origin>`) and hands the server the
/// ciphertext, replacing the one of that name.
pub(crate) async fn put<C: Connect>(
    sync: &DeviceSync<C>,
    _lease: &AdmissionLease,
    name: &str,
    value: &[u8],
) -> Result<SecretInfo, DeviceSyncError> {
    let name = name_of(name)?;
    let (origin, token, login) = logged_in(sync)?;
    let ciphertext = secret::seal(&login.key, &login.account, login.key_version, &name, value)
        .map_err(|_| DeviceSyncError::new("crypto", "비밀을 잠그지 못했습니다."))?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    remote
        .put_secret(&SecretPut { name, ciphertext })
        .await
        .map_err(account_error)
}

/// The secrets the server keeps for the account, by name, without their
/// ciphertexts. (사이버캠퍼스 asks `Remote::secrets` in its own requests.)
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "no screen lists the account's secrets yet")
)]
pub(crate) async fn list<C: Connect>(
    sync: &DeviceSync<C>,
    _lease: &AdmissionLease,
) -> Result<Vec<SecretInfo>, DeviceSyncError> {
    let (origin, token, _) = logged_in(sync)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    remote.secrets().await.map_err(account_error)
}

/// Deletes the secret `name` from the server; whether there was one.
pub(crate) async fn delete<C: Connect>(
    sync: &DeviceSync<C>,
    _lease: &AdmissionLease,
    name: &str,
) -> Result<bool, DeviceSyncError> {
    let name = name_of(name)?;
    let (origin, token, _) = logged_in(sync)?;
    let transport = sync.connect(&origin);
    let remote = Remote {
        transport: &transport,
        token: token.expose(),
    };
    remote
        .delete_secret(&SecretName { name })
        .await
        .map_err(account_error)
}
