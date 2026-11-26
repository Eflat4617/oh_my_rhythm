import { invoke } from '@tauri-apps/api/core';
import { isAndroid } from './platform';
import type { ServerChecks, ServerChecksInput } from './types';

// 서버가 확인합니다 (PHASE8-PLAN §2.1, §2.6, §2.8; tasks B38, C36): on a device logged in to a Rhythm
// 계정 the account's server detects 다시 맞추기 and checks the 과부하 주, so the device runs neither and
// the screens show the account's switches (`server_settings`) in place of the device's own. A device
// paired with a code, or with no server, reads `on_server: false` and shows what it always did. Reading
// asks the server nothing (the switches travel as a synced row).

/** The account's switches; null when the command failed, which the screens treat as no server. */
export async function readServerChecks(): Promise<ServerChecks | null> {
  try {
    return await invoke<ServerChecks>('device_sync_server_checks');
  } catch {
    return null;
  }
}

/** Saves one change over the switches as stored now (another device may have changed the others). */
export async function saveServerChecks(change: Partial<ServerChecksInput>): Promise<ServerChecks> {
  const stored = await invoke<ServerChecks>('device_sync_server_checks');
  const input: ServerChecksInput = {
    replanDetection: stored.replan_detection,
    overloadCheck: stored.overload_check,
    serverAlerts: stored.server_alerts,
    ...change,
  };
  return invoke<ServerChecks>('device_sync_server_checks_set', { input });
}

/**
 * What the 과부하 주 line says on an account's device: the switch is the account's; the server pushes the week to
 * phones with server alerts, and a device without them (a desktop, F2a) announces it itself from the plans that sync.
 */
export function overloadOnServerText(checks: ServerChecks): string {
  const pushed = checks.server_alerts ? '계정 서버가 매일 앞으로 4주를 살펴 ‘서버에서 휴대폰 알림 받기’를 켠 휴대폰에 알리고, ' : '';
  const here = isAndroid
    ? '서버 알림을 켜지 않은 휴대폰은 동기화된 계획으로 같은 주를 직접 알립니다.'
    : '이 기기는 동기화된 계획으로 같은 주를 직접 알립니다.';
  return `서버가 확인합니다 · ${pushed}${here} 이 계정의 모든 기기에 적용됩니다.`;
}
