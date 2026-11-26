import type { Page } from '@playwright/test';
import { readFileSync } from 'node:fs';

// What the Linux backend answers where it differs from the default (macOS-shaped) fixture (DECISIONS U34,
// D78–D82): platform_capabilities' Linux entries as capabilities_for(Platform::Linux) builds them, their
// sentences read from src-tauri/src/platform_support.rs so the two cannot drift. Each Linux feature adds its
// own entries here.
// Notifications (D79) go to the desktop's notification server: it answers ('ready'), answers without the
// actions capability ('no-actions': notifications come, clicks do not) or is missing ('none'). Linux has no
// permission prompt, so notification_authorization is the server's state and notification_request_permission
// only reads it. setNotificationServer on the page's __fixture changes the server for a later read.
// The tray (D80) is a StatusNotifierItem: the desktop has a host to show it ('ready'), has none ('no-host') or the
// AppIndicator library is missing ('no-library'); setTray on __fixture changes it for a later read. Login startup
// works only from an installed app ('installed'); a development build ('development') says why and writes
// nothing. Without these options the tray and login startup stay whatever mockDesktop answers.
// Local AI (D81) answers as the bundled llama.cpp build is there and answers --version ('ready'), is
// missing or does not start: mockDesktop's linuxLocalAi option, built with linuxLocalAi(), the bundle without
// its build unless given (intelligence/runtime_linux.rs).
// The updater (D82) is not there: platform_capabilities.updater says a new .deb goes over the installed one, and
// mockDesktop's linuxDevelopment answers it so.
// Secret Service (D78) keeps logins and keys: open unless `credentials` says missing (no service on the bus)
// or locked; a closed store fails the Cybercampus login's status, save (before anything reaches eClass) and
// forget with its reason, as the backend's vault does.
// It wraps the IPC mockDesktop installed, so call it after mockDesktop; linuxUserAgent (test.use) gives the
// settings their Linux shape (the hints name the store).
//   test.use({ userAgent: linuxUserAgent });
//   await mockDesktop(page, { linuxDevelopment: true });
//   await mockLinux(page, { notificationServer: 'no-actions', credentials: 'locked', tray: 'ready', autostart: 'installed' });
//   await mockDesktop(page, { linuxDevelopment: true, linuxLocalAi: linuxLocalAi('ready') });

const source = readFileSync(new URL('../../src-tauri/src/platform_support.rs', import.meta.url), 'utf8');
const runtimeLinux = readFileSync(new URL('../../src-tauri/src/intelligence/runtime_linux.rs', import.meta.url), 'utf8');

function constant(name: string): string {
  return sentence(name, new RegExp('const ' + name + ': &str =\\s*"([^"]+)"'));
}

function sentence(name: string, pattern: RegExp, from = source, file = 'platform_support.rs'): string {
  const found = from.match(pattern);
  if (!found) throw new Error(`linux-fixture.ts: ${file} no longer has the Linux ${name} sentence in the form this fixture reads`);
  return found[1];
}

/** The Linux sentences of platform_support.rs and intelligence/runtime_linux.rs. */
export const linuxText = {
  /** The notification server does not answer. */
  notifications: sentence('notification', /\n\s*Platform::Linux =>\s*\{?\s*"([^"]+)"/),
  /** The server shows notifications but cannot report a click. */
  notificationClicks: sentence('notification click', /const LINUX_NOTIFICATION_CLICKS: &str =\s*"([^"]+)"/),
  /** No StatusNotifierItem host on the session bus. */
  trayNoHost: constant('LINUX_TRAY_NO_HOST'),
  /** The AppIndicator library is missing. */
  trayNoLibrary: constant('LINUX_TRAY_NO_LIBRARY'),
  /** Not the installed app: login startup cannot be turned on. */
  autostartNotInstalled: constant('LINUX_AUTOSTART_NOT_INSTALLED'),
  /** Local AI: the bundle has no llama.cpp executable (a development run before staging). */
  localAiMissing: sentence('local AI', /\(Platform::Linux, Feature::LocalAi\) =>\s*\{?\s*"([^"]+)"/),
  /** Local AI: the executable is there but did not start. */
  localAiStartFailed: sentence('local AI start failure', /const START_FAILED: &str =\s*"([^"]+)"/, runtimeLinux, 'intelligence/runtime_linux.rs'),
  /** No Secret Service answers on the session bus (the arm macOS and Windows share and never show). */
  secretServiceMissing: sentence('missing Secret Service', /\(_, Feature::Credentials\) =>\s*\{?\s*"([^"]+)"/),
  /** The default keyring is locked or missing. */
  secretServiceLocked: sentence('locked keyring', /const SECRET_SERVICE_LOCKED: &str =\s*"([^"]+)"/),
  /** No in-app update (D82): a new .deb goes over the installed one. */
  updater: constant('UPDATER_LINUX'),
};

export interface FeatureSupport { available: boolean; supported: boolean; reason: string | null }

/**
 * platform_capabilities' local_ai on Linux (intelligence/runtime_linux.rs): the bundled llama.cpp
 * build is there and answers --version ('ready'), is missing, or does not start.
 */
export function linuxLocalAi(state: 'ready' | 'missing' | 'start-failed'): FeatureSupport {
  if (state === 'ready') return { available: true, supported: true, reason: null };
  return { available: false, supported: true, reason: state === 'missing' ? linuxText.localAiMissing : linuxText.localAiStartFailed };
}

/** WebKitGTK's user agent on Ubuntu, Tauri's Linux WebView. */
export const linuxUserAgent = 'Mozilla/5.0 (X11; Ubuntu; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15';

export type NotificationServer = 'ready' | 'no-actions' | 'none';
export type Tray = 'ready' | 'no-host' | 'no-library';
export type Autostart = 'installed' | 'development';

export interface LinuxFixtureOptions {
  /** The desktop's notification server: 'ready' unless given. */
  notificationServer?: NotificationServer;
  /** The tray's state; mockDesktop's answer unless given. */
  tray?: Tray;
  /** Whether this is the installed app; mockDesktop's answer unless given. */
  autostart?: Autostart;
  /** Secret Service: open unless given, missing (no service on the bus) or locked. */
  credentials?: 'open' | 'missing' | 'locked';
}

export async function mockLinux(page: Page, options: LinuxFixtureOptions = {}) {
  await page.addInitScript(({ text, options }) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockLinux needs mockDesktop first');
    let server: string = options.notificationServer ?? 'ready';
    fixture.setNotificationServer = (value: string) => { server = value; };
    const authorization = () => server === 'none' ? 'unavailable' : 'authorized';
    const closed = options.credentials === 'missing' ? text.secretServiceMissing : options.credentials === 'locked' ? text.secretServiceLocked : null;
    let tray: string | undefined = options.tray;
    fixture.setTray = (value: string) => { tray = value; };
    const trayReason = () => tray === 'no-host' ? text.trayNoHost : tray === 'no-library' ? text.trayNoLibrary : null;
    const installed = options.autostart === 'installed';
    // The lifecycle as the Linux backend keeps it: the saved choices, and the autostart entry's file.
    const lifecycle = { close_to_background: false, start_hidden: false, launch_at_login: false, autostart_enabled: false };
    const lifecycleStatus = async (args: any) => {
      const status = await invoke('lifecycle_status', args);
      return {
        ...status, ...(tray === undefined ? {} : { tray_available: tray === 'ready', close_to_background: lifecycle.close_to_background }),
        ...(options.autostart === undefined ? {} : { launch_at_login: lifecycle.launch_at_login, start_hidden: lifecycle.start_hidden, autostart_enabled: installed ? lifecycle.autostart_enabled : null }),
      };
    };
    const invoke = internals.invoke;
    internals.invoke = async (command: string, args: any = {}) => {
      if (['cybercampus_status', 'cybercampus_save_login', 'cybercampus_forget_login'].includes(command) && closed !== null) {
        fixture.calls.push({ command, args: JSON.parse(JSON.stringify(args)) });
        throw closed;
      }
      switch (command) {
        case 'platform_capabilities': {
          const capabilities = await invoke(command, args);
          const ready = server !== 'none';
          return {
            ...capabilities,
            notifications: { available: ready, supported: true, reason: !ready ? text.notifications : server === 'no-actions' ? text.notificationClicks : null },
            credentials: { available: closed === null, supported: true, reason: closed },
            ...(tray === undefined ? {} : { tray: { available: tray === 'ready', supported: true, reason: trayReason() } }),
            ...(options.autostart === undefined ? {} : { autostart: { available: installed, supported: true, reason: installed ? null : text.autostartNotInstalled } }),
          };
        }
        case 'lifecycle_status':
          if (tray === undefined && options.autostart === undefined) break;
          return lifecycleStatus(args);
        case 'lifecycle_set_close_to_background':
          if (tray === undefined) break;
          fixture.calls.push({ command, args: { ...args } });
          if (args.enabled && tray !== 'ready') throw '시스템 트레이를 사용할 수 없어 창을 닫을 때 백그라운드로 전환할 수 없습니다.';
          lifecycle.close_to_background = args.enabled;
          return lifecycleStatus({});
        case 'lifecycle_set_launch_at_login':
          if (options.autostart === undefined) break;
          fixture.calls.push({ command, args: { ...args } });
          if (!installed) throw text.autostartNotInstalled;
          lifecycle.launch_at_login = args.enabled;
          lifecycle.autostart_enabled = args.enabled;
          return lifecycleStatus({});
        case 'lifecycle_set_start_hidden':
          if (options.autostart === undefined) break;
          fixture.calls.push({ command, args: { ...args } });
          lifecycle.start_hidden = args.enabled;
          return lifecycleStatus({});
        case 'notification_authorization':
          fixture.calls.push({ command, args: {} });
          return authorization();
        case 'notification_request_permission':
          fixture.calls.push({ command, args: {} });
          return { status: authorization(), test_notification_requested: false };
      }
      return invoke(command, args);
    };
  }, { text: linuxText, options });
}
