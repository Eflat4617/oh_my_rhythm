import { invoke } from '@tauri-apps/api/core';
import { isAndroid } from './platform';
import type { DevicePushStatus, PushOpened } from './types';

// 서버에서 휴대폰 알림 받기 (PHASE8-PLAN §2.6, §2.8; tasks N5, C36): a phone logged in to a Rhythm
// 계정 registers with its server for the alerts the server computes. The status asks the account's
// server (`GET /v1/push`), so 설정 › 알림·백그라운드 reads it only on a logged-in phone. These
// commands are the phone's alone: only this module names them, every call refuses off the phone,
// and the desktop's capability does not grant them (tests/capabilities.test.mjs). Rejections are
// DeviceSyncError (`push_unavailable`, `push_failed`, a server refusal); read them with
// deviceSyncError.

const desktop = '휴대폰 앱에서만 쓰는 기능입니다.';

function phoneOnly() {
  // Rejected as the backend rejects, with words deviceSyncError shows.
  if (!isAndroid) throw desktop;
}

/** What this build, the phone and the account's server allow, and whether the person turned it on. */
export async function pushStatus(): Promise<DevicePushStatus> {
  phoneOnly();
  return invoke<DevicePushStatus>('device_sync_push_status');
}

/** Registers with the account's server (on) or unregisters and deletes the token and the keys (off). */
export async function setPush(enabled: boolean): Promise<DevicePushStatus> {
  phoneOnly();
  return invoke<DevicePushStatus>('device_sync_push_set', { enabled });
}

/**
 * The server push tapped last, once, with the notice it names when this phone has it (F2a); null when none was
 * tapped since the last ask. Also the one whose tap started the app, which came before the page listened.
 */
export async function takePushOpened(): Promise<PushOpened | null> {
  phoneOnly();
  return invoke<PushOpened | null>('device_sync_push_opened');
}
