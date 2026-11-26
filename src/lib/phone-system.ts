import { invoke } from '@tauri-apps/api/core';
import { isAndroid } from './platform';
import type { BackgroundStatus } from './types';

// The phone's own place in Android (PHASE6-PLAN §2.4, task B33): 백그라운드 계속 실행, a foreground
// service that keeps the app running in the background (the desktop keeps running through its tray
// instead), and the app's pages of Android's settings. These commands are the phone's alone: only
// this module names them, every call refuses off the phone, and the desktop's capability does not
// grant them (tests/capabilities.test.mjs).

const desktop = '휴대폰 앱에서만 쓰는 기능입니다.';

function phoneOnly() {
  // Rejected as the backend rejects, with words archiveError shows.
  if (!isAndroid) throw desktop;
}

/** Whether the app keeps running in the background, and why Android stopped it if it did. */
export async function backgroundStatus(): Promise<BackgroundStatus> {
  phoneOnly();
  return invoke<BackgroundStatus>('background_status');
}

/** Turns it on or off; answers once the service runs (or Android refused it) or has stopped. */
export async function setBackground(enabled: boolean): Promise<BackgroundStatus> {
  phoneOnly();
  return invoke<BackgroundStatus>('background_set', { enabled });
}

/** A page of Android's settings for the app: its notifications, or its exact alarms (알람 및 리마인더). */
export type AndroidSettingsPage = 'notifications' | 'exact_alarms';

/** Opens that page; the person comes back to the app afterwards. */
export async function openAndroidSettings(target: AndroidSettingsPage): Promise<void> {
  phoneOnly();
  await invoke('android_open_settings', { target });
}
