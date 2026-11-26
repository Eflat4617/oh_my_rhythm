import type { Page } from '@playwright/test';
import { readFileSync } from 'node:fs';

// What the Android app's backend answers where it differs from the desktop's (PHASE6-PLAN §2.3):
// platform_capabilities as capabilities_for(Platform::Android) builds it, its sentences read from
// src-tauri/src/platform_support.rs so the two cannot drift; lifecycle_status with no tray and no
// login registration; no update key; and the notification state. The phone sends OS notifications
// (B31): the permission is not asked yet unless `authorization` says, and
// notification_schedule_status answers with what the OS holds (`schedule`).
// The document picker (N3's files_* commands, PHASE6-PLAN §2.6) saves and picks files as `picker` says
// the person answers it, with the refusal and the runnable extensions read from src-tauri/src/files.rs;
// backup_create, backup_previous_data and backup_remove_previous_data answer as the phone's backend.
// 백그라운드 계속 실행 (B33's background_status and background_set) answers as `background` says, off and on
// Android 17 unless given, and android_open_settings records the page it was asked for.
// It wraps the IPC mockDesktop installed, so call it after mockDesktop.
//   await mockDesktop(page);
//   await mockAndroid(page, { authorization: 'authorized', schedule: { scheduled: 5 } });

const source = readFileSync(new URL('../../src-tauri/src/platform_support.rs', import.meta.url), 'utf8');
const filesSource = readFileSync(new URL('../../src-tauri/src/files.rs', import.meta.url), 'utf8');

function sentence(name: string, pattern: RegExp, from = source, file = 'platform_support.rs'): string {
  const found = from.match(pattern);
  if (!found) throw new Error(`android-fixture.ts: ${file} no longer has the Android ${name} sentence in the form this fixture reads`);
  return found[1];
}
const runnable = filesSource.match(/const RUNNABLE_EXTENSIONS: &\[&str\] = &\[([^\]]+)\]/);
if (!runnable) throw new Error('android-fixture.ts: files.rs no longer lists RUNNABLE_EXTENSIONS in the form this fixture reads');
/** The extensions files.rs never opens on the phone (installers and formats that run). */
export const runnableExtensions = [...runnable[1].matchAll(/"([^"]+)"/g)].map((match) => match[1]);

/** The Android sentences of platform_support.rs. */
export const androidText = {
  tray: sentence('tray', /\(Platform::Android, Feature::Tray\) =>\s*\{?\s*"([^"]+)"/),
  autostart: sentence('autostart', /\(Platform::Android, Feature::Autostart\) =>\s*\{?\s*"([^"]+)"/),
  credentials: sentence('credentials', /\(Platform::Android, Feature::Credentials\) =>\s*\{?\s*"([^"]+)"/),
  localAi: sentence('local AI', /\(Platform::Android, Feature::LocalAi\) =>\s*\{?\s*"([^"]+)"/),
  notifications: sentence('notification', /\n\s*Platform::Android =>\s*\{?\s*"([^"]+)"/),
  updater: sentence('updater', /const UPDATER_ANDROID: &str =\s*"([^"]+)"/),
  picker: sentence('document picker', /const DOCUMENT_PICKER_UNAVAILABLE: &str =\s*"([^"]+)"/),
  viewRefused: sentence('view refusal', /const VIEW_REFUSED: &str =\s*"([^"]+)"/, filesSource, 'files.rs'),
};

export interface AndroidFixtureOptions {
  /** The notification authorization as notification_authorization names it; 'not_determined' unless given. */
  authorization?: string;
  /** What notification_schedule_status answers: none scheduled, on time, unless given; 'error' fails the read. */
  schedule?: { scheduled?: number; exact?: boolean | null } | 'error';
  /** Whether the Keystore-backed credential store opened; true unless given. */
  credentials?: boolean;
  /** The document picker: whether it loaded (true unless given) and how the person answers it. */
  picker?: {
    available?: boolean;
    /** The name a saved file gets (files_export, files_save_resource): the suggested one unless given, null when the person backs out. */
    saveAs?: string | null;
    /** The backup the person picks (files_import), null when they close the picker; Rhythm.rhythm-backup unless given. */
    pick?: { name: string; bytes: number } | null;
    /** Commands of the picker that fail with this message. */
    fail?: Record<string, string>;
  };
  /** What finished restores left (backup_previous_data); nothing unless given. */
  previous?: { folders: number; bytes: number; restored_at: string | null; removed_after: string | null };
  /**
   * 백그라운드 계속 실행: whether it is on and runs, why Android stopped it, Android's daily limit (6 hours,
   * null before Android 15), whether turning it on is refused (`start`: the service then does not run and
   * the answer says refused) and commands that fail with a message.
   */
  background?: {
    enabled?: boolean;
    running?: boolean;
    stopped?: 'timeout' | 'refused' | null;
    stoppedAt?: string | null;
    dailyLimitHours?: number | null;
    refuseStart?: boolean;
    fail?: Record<string, string>;
  };
}

export async function mockAndroid(page: Page, options: AndroidFixtureOptions = {}) {
  await page.addInitScript(({ text, options, runnable }) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockAndroid needs mockDesktop first');
    let authorization = options.authorization ?? 'not_determined';
    const granted = () => ['authorized', 'granted', 'provisional', 'ephemeral'].includes(authorization);
    const unsupported = (reason: string) => ({ available: false, supported: false, reason });
    const picker = options.picker ?? {};
    const cache = '/data/user/0/io.github.eflat4617.ohmyrhythm/cache/rhythm-files';
    let exports = 0;
    const targets = new Set<string>();
    const none = { folders: 0, bytes: 0, restored_at: null, removed_after: null };
    let previous = options.previous ?? none;
    const named = (path: string) => path.slice(path.lastIndexOf('/') + 1);
    // As files.rs view_refusal: an installer or a format that runs, by its extension or stored type.
    const refused = (resource: any) => {
      const extension = /\.([^.]+)$/.exec(resource.filename ?? '')?.[1]?.toLowerCase();
      return (extension && runnable.includes(extension)) || /^(application\/vnd\.android\.package-archive|text\/html|image\/svg\+xml|application\/(x-)?(javascript|xml|executable|msdownload))/i.test(resource.mime ?? '');
    };
    const saveFile = (suggested: string) => picker.saveAs === null ? { saved: false, name: null } : { saved: true, name: picker.saveAs ?? suggested };
    const files = ['files_export_target', 'files_export', 'files_import', 'files_view_resource', 'files_save_resource', 'backup_previous_data', 'backup_remove_previous_data'];
    const given = options.background ?? {};
    const background = {
      supported: true, enabled: given.enabled ?? false, running: given.running ?? given.enabled ?? false,
      stopped: given.stopped ?? null, stopped_at: given.stoppedAt ?? null,
      daily_limit_hours: given.dailyLimitHours === undefined ? 6 : given.dailyLimitHours,
      wake_minutes: 15, wakes: 0, last_wake_at: null,
    };
    const system = ['background_status', 'background_set', 'android_open_settings'];
    const invoke = internals.invoke;
    internals.invoke = async (command: string, args: any = {}) => {
      if (files.includes(command) || command === 'backup_create') fixture.calls.push({ command, args: JSON.parse(JSON.stringify(args)) });
      if (picker.fail?.[command]) throw picker.fail[command];
      if (system.includes(command)) {
        fixture.calls.push({ command, args: JSON.parse(JSON.stringify(args)) });
        if (given.fail?.[command]) throw given.fail[command];
      }
      switch (command) {
        case 'background_status':
          return { ...background };
        case 'background_set':
          background.enabled = Boolean(args.enabled);
          background.running = background.enabled && !given.refuseStart;
          background.stopped = background.enabled && given.refuseStart ? 'refused' : null;
          background.stopped_at = background.stopped ? '2026-11-24T01:00:00Z' : null;
          return { ...background };
        case 'android_open_settings':
          if (!['notifications', 'exact_alarms'].includes(args.target)) throw '열 수 없는 Android 설정입니다.';
          return null;
        case 'files_export_target': {
          const path = `${cache}/export/${++exports}/${String(args.name).replace(/[\/\\]/g, '_')}`;
          targets.add(path);
          return path;
        }
        case 'backup_create':
          if (!targets.has(args.destination)) return invoke(command, args);
          return { format_version: 1, created_at: '1795564800', database_schema: 30, documents: 12, resources: 3, resource_bytes: 1536, includes_model_weights: false };
        case 'calendar_export':
          if (!targets.has(args.destination)) throw '앱이 만든 파일이 아닙니다.';
          return invoke(command, args);
        case 'files_export':
          if (!targets.delete(args.path)) throw '앱이 만든 파일이 아닙니다.';
          return saveFile(named(args.path));
        case 'files_import': {
          if (args.kind !== 'backup') throw '가져올 수 없는 종류입니다.';
          if (picker.pick === null) return null;
          const pick = picker.pick ?? { name: 'Rhythm.rhythm-backup', bytes: 58985 };
          return { path: `${cache}/import/1/${pick.name}`, name: pick.name, bytes: pick.bytes };
        }
        case 'files_view_resource': {
          const resource = (fixture.options.resources ?? []).find((row: any) => row.id === args.id);
          if (!resource || resource.status !== 'downloaded') throw '내려받은 첨부 자료가 없습니다.';
          if (refused(resource)) throw text.viewRefused;
          return null;
        }
        case 'files_save_resource': {
          const resource = (fixture.options.resources ?? []).find((row: any) => row.id === args.id);
          if (!resource || resource.status !== 'downloaded') throw '내려받은 첨부 자료가 없습니다.';
          return saveFile(resource.filename);
        }
        case 'backup_previous_data':
          return previous;
        case 'backup_remove_previous_data':
          previous = none;
          return previous;
        case 'platform_capabilities':
          fixture.calls.push({ command, args: {} });
          return {
            notifications: { available: granted(), supported: true, reason: granted() ? null : text.notifications },
            restore: { available: true, supported: true, reason: null },
            updater: unsupported(text.updater),
            tray: unsupported(text.tray),
            autostart: unsupported(text.autostart),
            credentials: options.credentials === false ? { available: false, supported: true, reason: text.credentials } : { available: true, supported: true, reason: null },
            local_ai: unsupported(text.localAi),
            document_picker: picker.available === false ? { available: false, supported: true, reason: text.picker } : { available: true, supported: true, reason: null },
          };
        case 'lifecycle_status':
          return { ...(await invoke(command, args)), autostart_enabled: null, tray_available: false };
        case 'notification_authorization':
          fixture.calls.push({ command, args: {} });
          return authorization;
        case 'notification_request_permission':
          fixture.calls.push({ command, args: {} });
          // Android's prompt, answered Allow; once refused, Android may not ask again.
          if (authorization === 'not_determined') authorization = 'authorized';
          return { status: authorization, test_notification_requested: false };
        case 'notification_schedule_status':
          fixture.calls.push({ command, args: {} });
          if (options.schedule === 'error') throw '예약된 알림을 읽지 못했습니다.';
          return { supported: true, scheduled: options.schedule?.scheduled ?? 0, exact: options.schedule?.exact === undefined ? true : options.schedule.exact };
        case 'updater_configured':
          fixture.calls.push({ command, args: {} });
          return false;
      }
      return invoke(command, args);
    };
  }, { text: androidText, options, runnable: runnableExtensions });
}
