import { expect, type Page } from '@playwright/test';
import type { DeviceSyncBackup, DeviceSyncChanged, DeviceSyncCheck, DeviceSyncConflict, DeviceSyncDevice, DeviceSyncError, DeviceSyncPreview, DeviceSyncProblem, DeviceSyncState } from '../../src/lib/types';

// The mocked device sync commands (설정 › 기기 동기화, task C25). fixture.ts
// knows none of them, so this wraps the IPC `mockDesktop` installs (call it
// first): `device_sync_*` invokes are answered here and recorded in
// `window.__fixture.calls` like the others, and the window's listeners for
// `device-sync://status` and `device-sync://changed` are kept so a test can
// raise them. It mirrors src-tauri/src/device_sync (commands.rs, runner.rs,
// origin.rs, conflicts.rs) and the server's answers: the Korean
// `{ code, message, issues }` rejections, every field checked before any
// request, a login that leaves sync off until 합치기, the problems and the
// states' messages, a status announced after each change. Like the backend it
// never holds a token, and it keeps no code a person typed: only the
// invitations the server would take. Task B28's choices are here too (task C26): 합치기 미리
// 보기, a local backup before 합치기, 서버 자료로 시작 and 이 기기를 서버에
// 맞추기, the server's own backup before 복원한 자료를 서버에 올리기, each
// announcing the status and, as it wrote records, `device-sync://changed`.
// 서버와 같은지 확인 (device_sync_check, task Z4) runs a round first when on.
// A Rhythm 계정 (task C34 over B34's commands, device_sync/commands/account.rs),
// the only way a device joins (DECISIONS U48: no pairing): the server is the
// account server with `accounts` (none unless given; `null` makes it a
// one-space server, as a development build's stand-in may name), and a paired
// device starts logged in to `account` ('minji' unless given; `null` for a
// device whose credential store cannot say now). 로그인, 초대 코드로
// 시작 (a reset one too, on this logged-in device or another), 비밀번호
// 바꾸기, 서버에서 열쇠 지우기 and 열쇠 보내기 check their fields as the
// backend does and answer as the server would; the status then has
// `account` and the account's messages. It keeps the passwords the server
// would check against, never one a test did not give it.
//   await mockDesktop(page);
//   await mockDeviceSync(page, { accounts: [syncAccount({ invite: 'ABCDE-FGHJK', password: null })] });

/** An account of the account server: its 아이디, its password (null until an invitation sets one) and an unused invitation. */
/** The Rhythm 계정 server a login goes to (origin.rs ACCOUNT_SERVER, DECISIONS U48). */
export const ACCOUNT_SERVER = 'https://rhythm.type-allegro.dev';

export interface DeviceSyncFixtureAccount {
  name: string;
  password: string | null;
  /** An invitation the server still takes, as shown (ABCDE-FGHJK). */
  invite?: string | null;
  disabled?: boolean;
}

export interface DeviceSyncFixtureOptions {
  /** 'off' unless given. */
  state?: DeviceSyncState;
  /** Paired with a server: true unless the state is 'off'. */
  paired?: boolean;
  /** The paired origin, the account server (ACCOUNT_SERVER) unless given. */
  origin?: string;
  /** This device's name, 연구실 노트북 unless given. */
  deviceName?: string;
  /** Whether this device has an OS credential store; true unless given. */
  tokenStorage?: boolean;
  /** Whether the store holds the paired server's token; true while paired unless given. */
  tokenSaved?: boolean;
  pending?: number;
  lastSuccessAt?: string | null;
  /** The last round's failure while on; in 'stopped', why the server would not take this device's changes ('too_large' or 'server'). */
  problem?: DeviceSyncProblem | null;
  clockSkewMinutes?: number | null;
  conflicts?: DeviceSyncConflict[];
  /** The server's other devices; this one joins them once paired. */
  devices?: Omit<DeviceSyncDevice, 'current'>[];
  /** In 'choose': a restore here ('restored', unless given), of the server ('server_restored'), or of the server while this device was disconnected ('rejoined'). */
  chooseReason?: 'restored' | 'server_restored' | 'rejoined';
  /** A login finds the server gone back to a backup since the base this device kept: 'choose' (DECISIONS D70). */
  pairRejoins?: boolean;
  /** The newest local backup a choice made. */
  localBackup?: DeviceSyncBackup | null;
  /** What 합치기 미리 보기 answers; a server with records unless given. */
  preview?: Partial<DeviceSyncPreview>;
  /** What 서버와 같은지 확인 finds once nothing is left to push: the same records unless given. */
  check?: Partial<Pick<DeviceSyncCheck, 'result' | 'local_records' | 'server_records'>>;
  /** Records 복원한 자료를 서버에 올리기 marks to push: 3 unless given. */
  uploadMarks?: number;
  /** The server cannot be reached. */
  offline?: boolean;
  /** What the first round of 합치기 logs. */
  mergeConflicts?: DeviceSyncConflict[];
  /** Conflicts whose revert would break a rule across rows. */
  refuseRevert?: number[];
  /** How long a request to the server takes, in ms. */
  delay?: number;
  /** One error per command, thrown on its next call only. */
  failNext?: Record<string, DeviceSyncError>;
  /** The account server's accounts: none unless given (the paired device's own when it is logged in); null: a one-space server. */
  accounts?: DeviceSyncFixtureAccount[] | null;
  /** The account a paired device is logged in to (its 아이디): 'minji' unless given; null: its login cannot be read now. */
  account?: string | null;
  /** Whether this device sends the account key: true unless given. */
  supplyKey?: boolean;
  /** What this device last heard of the account's core: 'held' unless given. */
  serverKey?: 'held' | 'needed' | null;
  keyRefused?: boolean;
  /** A device of the account asked the server to forget the key (K3: account-wide until 열쇠 보내기). */
  keyForgotten?: boolean;
  /** The account keeps the eClass login on its server, which last fetched then (runner.rs `ServerCampus`). */
  serverCampus?: { last_success_at: string | null } | null;
  /** How long Argon2id takes, in ms (once for a login or an invitation, twice for a password change). */
  deriveMs?: number;
  /** The account's switches (`server_settings`, B38): all off unless given. */
  serverChecks?: Partial<DeviceSyncFixtureChecks>;
  /** The account's server pushes the shared feed's new notices too (`serve --feed`, E1): false unless given. */
  feedAlerts?: boolean;
  /** A server push tapped before the page listened: it started the app (push_opened.rs, F2a). */
  pushTapped?: string;
  /** The notices this phone holds, by `<source>/<external id>`, as push_opened.rs finds them. */
  pushNotices?: Record<string, number>;
  /** 서버에서 휴대폰 알림 받기 (N5): what the phone and the server allow, and what the phone keeps. */
  push?: Partial<DeviceSyncFixturePush>;
}

export interface DeviceSyncFixtureChecks { replan_detection: boolean; overload_check: boolean; server_alerts: boolean }

export interface DeviceSyncFixturePush {
  /** The APK has the push module (and its Firebase app); true unless given. */
  inBuild: boolean;
  /** The phone has Google Play services; true unless given. */
  playServices: boolean;
  /** The account's server sends FCM; true unless given. */
  served: boolean;
  /** The person turned it on here; false unless given. */
  enabled: boolean;
  /** The server holds this phone's registration. */
  registered: boolean;
  /** Firebase refuses the token on the next 켜기. */
  refuse: boolean;
}

export interface DeviceSyncFixtureState {
  state: DeviceSyncState;
  paired: boolean;
  origin: string | null;
  deviceName: string | null;
  tokenStorage: boolean;
  tokenSaved: boolean;
  pending: number;
  lastSuccessAt: string | null;
  lastAttemptAt: string | null;
  problem: DeviceSyncProblem | null;
  clockSkewMinutes: number | null;
  conflicts: DeviceSyncConflict[];
  /** The server's devices, this one (`thisDevice`) included once paired. */
  devices: Omit<DeviceSyncDevice, 'current'>[];
  thisDevice: string | null;
  offline: boolean;
  chooseReason: 'restored' | 'server_restored' | 'rejoined';
  localBackup: DeviceSyncBackup | null;
  /** The backups the server made before an upload. */
  serverBackups: number;
  /** An account server's accounts; null for a one-space server. */
  accounts: DeviceSyncFixtureAccount[] | null;
  /** This device's login: the account's 아이디 and whether it sends the key. */
  login: { name: string; supply: boolean } | null;
  serverKey: 'held' | 'needed' | null;
  keyRefused: boolean;
  keyForgotten: boolean;
  serverCampus: { last_success_at: string | null } | null;
  /** Failed logins of each 아이디 since its last success, and wrong invitations. */
  failedLogins: Record<string, number>;
  wrongInvites: number;
  checks: DeviceSyncFixtureChecks;
  push: DeviceSyncFixturePush;
}

export async function mockDeviceSync(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await page.addInitScript((options: DeviceSyncFixtureOptions) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockDeviceSync needs mockDesktop first');
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    // ACCOUNT_SERVER above (this function runs in the page, apart from the module).
    const accountServer = 'https://rhythm.type-allegro.dev';
    const ALPHABET = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
    // PairingCode::parse: case, hyphens and spaces do not matter; O reads as 0, I and L as 1.
    const canonical = (input: string): string | null => {
      let code = '';
      for (const character of input) {
        if (character === '-' || /\s/.test(character)) continue;
        let symbol = character.toUpperCase();
        if (symbol === 'O') symbol = '0';
        else if (symbol === 'I' || symbol === 'L') symbol = '1';
        else if (symbol.length !== 1 || !ALPHABET.includes(symbol)) return null;
        if (code.length === 10) return null;
        code += symbol;
      }
      return code.length === 10 ? code : null;
    };
    const paired = options.paired ?? (options.state !== undefined && options.state !== 'off');
    let clock = Date.parse('2026-11-24T01:00:00.000Z');
    const tick = () => new Date(clock += 60_000).toISOString();
    let ids = 0;
    const newId = () => `0193a5f0-0000-7000-8000-${String(++ids).padStart(12, '0')}`;
    const thisDevice = paired ? newId() : null;
    // Every paired device is a Rhythm 계정's (commands/account.rs; runner.rs leave_pairing).
    const account = options.account === undefined ? (paired ? 'minji' : null) : options.account;
    const state: DeviceSyncFixtureState = {
      state: options.state ?? 'off',
      paired,
      origin: paired ? options.origin ?? accountServer : null,
      deviceName: paired ? options.deviceName ?? '연구실 노트북' : options.deviceName ?? null,
      tokenStorage: options.tokenStorage ?? true,
      tokenSaved: paired ? options.tokenSaved ?? true : false,
      pending: options.pending ?? 0,
      lastSuccessAt: options.lastSuccessAt ?? null,
      lastAttemptAt: options.lastSuccessAt ?? null,
      problem: options.problem ?? null,
      clockSkewMinutes: options.clockSkewMinutes ?? null,
      conflicts: copy(options.conflicts ?? []),
      devices: [
        ...(thisDevice ? [{ id: thisDevice, name: options.deviceName ?? '연구실 노트북', paired_at: '2026-11-20T03:00:00.000Z', last_seen_at: '2026-11-24T00:58:00.000Z', revoked_at: null }] : []),
        ...copy(options.devices ?? []),
      ],
      thisDevice,
      offline: options.offline ?? false,
      chooseReason: options.chooseReason ?? 'restored',
      localBackup: copy(options.localBackup ?? null),
      serverBackups: 0,
      accounts: options.accounts === null
        ? null
        : copy(options.accounts ?? (account ? [{ name: account, password: '오래 기억할 비밀번호' }] : [])).map((entry) => ({ ...entry, invite: entry.invite ? canonical(entry.invite) ?? entry.invite : null })),
      login: paired && account ? { name: account, supply: options.supplyKey ?? true } : null,
      serverKey: paired && account ? (options.serverKey === undefined ? 'held' : options.serverKey) : null,
      keyRefused: options.keyRefused ?? false,
      keyForgotten: options.keyForgotten ?? false,
      serverCampus: options.serverCampus ?? null,
      failedLogins: {},
      wrongInvites: 0,
      checks: { replan_detection: false, overload_check: false, server_alerts: false, ...(options.serverChecks ?? {}) },
      push: { inBuild: true, playServices: true, served: true, enabled: false, registered: false, refuse: false, ...(options.push ?? {}) },
    };
    // A device that starts revoked was revoked on the server.
    if (state.state === 'revoked' && state.devices[0]) state.devices[0].revoked_at = '2026-11-23T12:00:00.000Z';
    const failNext: Record<string, DeviceSyncError> = { ...(options.failNext ?? {}) };
    let syncing = false;

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (issues: { path: string; message: string }[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    // runner.rs Problem::message.
    const PROBLEM: Record<DeviceSyncProblem, string> = {
      offline: '서버에 연결하지 못했습니다. 네트워크가 돌아오면 다시 맞춥니다.',
      unauthorized: '서버가 이 기기를 알아보지 못합니다. 로그아웃한 뒤 다시 로그인해 주세요.',
      no_token: '이 기기에 동기화 토큰이 없습니다. 로그아웃한 뒤 다시 로그인해 주세요.',
      no_token_store: '이 기기에는 동기화 토큰을 둘 운영체제 보안 저장소가 없습니다.',
      not_a_server: '기기 동기화 서버의 응답이 아닙니다. 잠시 뒤 다시 맞춥니다.',
      server: '서버가 요청을 처리하지 못했습니다. 잠시 뒤 다시 맞춥니다.',
      too_large: '올릴 변경이 서버의 한도보다 큽니다.',
      busy: '다른 기기가 계속 올리고 있어 이번에는 맞추지 못했습니다. 곧 다시 맞춥니다.',
      storage: '이 기기의 저장소 오류로 동기화하지 못했습니다.',
    };
    // runner.rs state_message.
    const stateMessage = (): string | null => {
      switch (state.state) {
        case 'off': return state.origin ? '로그인했습니다. 합치기를 누르면 이 기기를 로컬 백업한 뒤 이 기기의 자료와 계정의 자료를 합쳐 동기화를 시작합니다. 서버 자료로 시작할 수도 있습니다.' : null;
        case 'paused': return '일시 중지했습니다. 다시 켜면 그동안 바뀐 내용을 맞춥니다.';
        case 'choose': return state.chooseReason === 'rejoined'
          ? '로그아웃한 사이 서버를 백업으로 되돌려, 로그아웃하기 전에 맞춘 상태에서 이어 합칠 수 없습니다. 이 기기를 서버에 맞출지, 이 기기의 자료를 서버에 올릴지 골라 주세요.'
          : state.chooseReason === 'server_restored'
            ? '서버를 백업으로 되돌려 동기화를 멈췄습니다. 이 기기를 서버에 맞출지, 이 기기의 자료를 서버에 올릴지 골라 주세요.'
            : '백업을 복원해 동기화를 멈췄습니다. 이 기기를 서버에 맞출지, 복원한 자료를 서버에 올릴지 골라 주세요.';
        case 'upgrade': return '앱을 업데이트해야 동기화가 이어집니다.';
        case 'revoked': return '이 기기의 로그인이 끊겼습니다. 다시 쓰려면 로그아웃한 뒤 다시 로그인해 주세요.';
        case 'stopped': return state.problem === 'too_large'
          ? '올릴 변경 가운데 서버가 받을 수 있는 크기를 넘는 것이 있어 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다.'
          : state.problem
            ? '서버가 이 기기의 변경을 받지 않아 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다.'
            : '이 기기의 자료와 서버의 자료를 합칠 수 없어 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다.';
        default: return null;
      }
    };
    const problem = (kind: DeviceSyncProblem) => error(kind, PROBLEM[kind]);
    const OFFLINE = error('offline', '서버에 연결하지 못했습니다. 네트워크를 확인해 주세요.');
    const REVOKED = error('revoked', '이 기기의 로그인이 끊겼습니다. 다시 쓰려면 로그아웃한 뒤 다시 로그인해 주세요.');
    const wrongState = (message: string) => error('wrong_state', message);

    // runner.rs disconnected: on, and nothing through for over five minutes (or tried and never through).
    const cut = () => state.state === 'on' && (state.lastSuccessAt ? Date.now() - Date.parse(state.lastSuccessAt) > 5 * 60_000 : state.lastAttemptAt !== null);
    // runner.rs DeviceSync::status.
    const status = () => {
      let current: DeviceSyncProblem | null = state.state === 'on' || state.state === 'stopped' ? state.problem : null;
      if ((state.state === 'on' || state.state === 'paused') && state.origin && !state.tokenSaved) current = state.tokenStorage ? 'no_token' : 'no_token_store';
      const login = state.origin && state.tokenStorage ? state.login : null;
      const message = current && state.state !== 'stopped' ? PROBLEM[current] : stateMessage();
      const account = login
        ? { account: { name: login.name, supply_key: login.supply, server_key: state.serverKey, key_refused: state.keyRefused, key_forgotten: state.keyForgotten, disconnected: cut(), server_campus: copy(state.serverCampus) } }
        : {};
      return copy({
        state: state.state, paired: state.origin !== null, origin: state.origin, device_name: state.deviceName,
        syncing, offline: current === 'offline', pending: state.pending,
        conflicts: state.conflicts.filter((entry) => !entry.reverted_at).length,
        last_success_at: state.lastSuccessAt, last_attempt_at: state.lastAttemptAt,
        problem: current, message,
        token_storage: state.tokenStorage, token_saved: state.origin !== null && state.tokenStorage && state.tokenSaved,
        clock_skew_minutes: state.clockSkewMinutes,
        choose_reason: state.state === 'choose' ? state.chooseReason : null,
        local_backup: state.localBackup,
        ...account,
      });
    };
    // local_backup.rs make: the whole profile, named for the choice, in <data folder>/device-sync-backups/.
    const backUp = (reason: string) => {
      const at = tick();
      const name = `rhythm-${at.replace(/[-:]/g, '').replace(/\.\d+/, '')}-${reason}.rhythm-backup`;
      state.localBackup = { path: `/home/me/.local/share/io.github.eflat4617.ohmyrhythm/device-sync-backups/${name}`, name, created_at: at };
    };
    // round/choices.rs preview: a server with records unless the options say otherwise. As a two-way merge
    // logs them: a value of each differing task, and the notice state the server deleted.
    const preview = (): DeviceSyncPreview => copy({
      server_empty: false, server_records: 12, local_records: 9, server_only: 4, local_only: 1, differing: 2, deleted_here: 1, changed_here: 0, removed_here: 0,
      conflicts: 3, deleted_conflicts: 1,
      waits_for_choice: false,
      kinds: [
        { kind: 'task', label: '할 일', server_only: 3, local_only: 1, differing: 2, deleted_here: 0, changed_here: 0, removed_here: 0, conflicts: 2 },
        { kind: 'notice_state', label: '공지 상태', server_only: 1, local_only: 0, differing: 0, deleted_here: 1, changed_here: 0, removed_here: 0, conflicts: 1 },
      ],
      ...options.preview,
    });
    // After a choice wrote records here (runner.rs settle).
    const wrote = (written: number) => emit('device-sync://changed', { pulled: written, written, pushed: 0, conflicts: 0, replan: [], overlapping_terms: [] });

    // The window's listeners, by event, found through the event plugin's invokes.
    const callbacks = new Map<number, (event: { event: string; id: number; payload: unknown }) => void>();
    const listeners = new Map<string, Map<number, number>>([['device-sync://status', new Map()], ['device-sync://changed', new Map()], ['device-sync://push-opened', new Map()]]);
    // push_opened.rs: the tapped push's target until the page takes it.
    let tapped: string | null = options.pushTapped ?? null;
    let eventId = 0;
    const emit = (event: string, payload: unknown) => {
      for (const handler of listeners.get(event)?.values() ?? []) callbacks.get(handler)?.({ event, id: ++eventId, payload: copy(payload) });
    };
    const announce = () => emit('device-sync://status', status());

    // wire::device_name.
    const deviceName = (name: string) => {
      const trimmed = name.trim();
      const length = [...trimmed].length;
      return length === 0 || length > 64 || /[\x00-\x1f\x7f-\x9f]/.test(trimmed) ? null : trimmed;
    };
    // account.rs account_name: trimmed, lowercase, 3 to 32 of a-z 0-9 . _ -.
    const accountName = (text: string) => {
      const name = text.trim().toLowerCase();
      return /^[a-z0-9._-]{3,32}$/.test(name) ? name : null;
    };
    const BAD_ACCOUNT = '아이디는 3~32자의 영문 소문자, 숫자, 점(.), 밑줄(_), 붙임표(-)로 입력해 주세요.';
    // commands/account.rs check_password: as typed, 1 to 256 characters (counted in NFC), a new one at least 10.
    const checkPassword = (text: string, fresh: boolean): string | null => {
      const length = [...text.normalize('NFC')].length;
      if (!length) return '비밀번호를 입력해 주세요.';
      if (length > 256) return '비밀번호는 256자 이내로 입력해 주세요.';
      return fresh && length < 10 ? '새 비밀번호는 10자 이상으로 정해 주세요.' : null;
    };
    // commands/account.rs logged_in: paired, its token, and a login; the server's account.
    const loggedIn = () => {
      pairedWithToken();
      const entry = state.login && state.accounts?.find((other) => other.name === state.login?.name);
      if (!entry) throw error('not_logged_in', 'Rhythm 계정으로 로그인한 기기에서만 할 수 있습니다.');
      return entry;
    };
    // commands.rs paired: the origin and this device's token for it.
    const pairedWithToken = () => {
      if (!state.origin) throw error('not_paired', '먼저 Rhythm 계정에 로그인해 주세요.');
      if (!state.tokenStorage) throw problem('no_token_store');
      if (!state.tokenSaved) throw problem('no_token');
    };
    const me = () => state.devices.find((device) => device.id === state.thisDevice) ?? null;
    // DeviceSync::on_account: paired with a login.
    const onAccount = () => Boolean(state.origin && state.login);
    // device_sync/push.rs: the phone is Android (its user agent, as lib/platform.ts reads it).
    const phone = /Android/i.test(navigator.userAgent);
    const PHONE_ONLY = '서버 알림은 휴대폰 앱에서만 받을 수 있습니다. 데스크톱 앱은 열려 있는 동안 서버의 소식을 바로 받습니다.';
    const PUSH_TEXT = {
      notInBuild: '이 휴대폰 앱에는 서버 알림이 들어 있지 않습니다. 서버 알림이 들어 있는 APK를 설치해 주세요.',
      noPlayServices: '이 휴대폰에는 Google Play 서비스가 없어 서버 알림을 받을 수 없습니다.',
      loggedOut: 'Rhythm 계정으로 로그인한 휴대폰에서만 서버 알림을 받을 수 있습니다.',
      notServed: '이 서버는 휴대폰 알림을 보내지 않습니다. 서버 운영자에게 알려 주세요.',
    };
    const pushUnavailable = () => !state.push.inBuild ? PUSH_TEXT.notInBuild : !state.push.playServices ? PUSH_TEXT.noPlayServices : null;
    // commands/push.rs status_with: what the phone keeps, and the server's word when it answers.
    const pushStatus = () => {
      if (!phone) return { available: false, reason: PHONE_ONLY, enabled: false, registered: null };
      const reason = pushUnavailable();
      if (reason) return { available: false, reason, enabled: false, registered: null };
      if (!onAccount()) return { available: false, reason: PUSH_TEXT.loggedOut, enabled: false, registered: null };
      if (state.offline) return { available: true, reason: null, enabled: state.push.enabled, registered: null };
      if (!state.push.served) return { available: false, reason: PUSH_TEXT.notServed, enabled: false, registered: null };
      return { available: true, reason: null, enabled: state.push.enabled, registered: state.push.enabled ? state.push.registered : null };
    };
    // A request to the server: it takes `delay` and fails while the server cannot be reached.
    const reach = async () => {
      if (options.delay) await wait(options.delay);
      if (state.offline) throw OFFLINE;
      if (me()?.revoked_at) throw REVOKED;
    };
    const devices = () => copy(state.devices.map((device) => ({ ...device, current: device.id === state.thisDevice })));
    // conflicts.rs list: the newest `limit` entries (200 unless given).
    const conflicts = (limit?: number) => copy([...state.conflicts].sort((a, b) => b.id - a.id).slice(0, limit ?? 200));

    // One round (round.rs, runner.rs sync_once), announced as it starts and ends.
    const round = async (first: boolean) => {
      syncing = true;
      announce();
      if (options.delay) await wait(options.delay);
      syncing = false;
      state.lastAttemptAt = tick();
      if (state.state !== 'on') return;
      if (state.offline) { state.problem = 'offline'; return; }
      if (me()?.revoked_at) { state.state = 'revoked'; state.problem = null; return; }
      // runner.rs keep_key: an account's core waiting for the key gets it from a device that sends it.
      if (state.login?.supply && state.serverKey === 'needed' && !state.keyRefused && !state.keyForgotten) state.serverKey = 'held';
      state.problem = null;
      state.lastSuccessAt = state.lastAttemptAt;
      const pushed = state.pending;
      state.pending = 0;
      const self = me();
      if (self) self.last_seen_at = state.lastAttemptAt;
      const logged = first ? copy(options.mergeConflicts ?? []) : [];
      state.conflicts.push(...logged);
      if (logged.length || pushed) emit('device-sync://changed', { pulled: 0, written: logged.length, pushed, conflicts: logged.length, replan: [], overlapping_terms: [] });
    };

    const handle = async (command: string, args: any) => {
      const failure = failNext[command];
      if (failure) { delete failNext[command]; throw copy(failure); }
      switch (command) {
        case 'device_sync_status': return status();
        case 'device_sync_merge': {
          if (state.state !== 'off') throw wrongState('기기 동기화가 이미 켜져 있습니다.');
          pairedWithToken();
          backUp('merge');
          // round.rs rebase: a base of a server epoch the server left waits in 고르기 (DECISIONS D70).
          if (preview().waits_for_choice) {
            Object.assign(state, { state: 'choose', chooseReason: 'server_restored' });
            announce();
            return status();
          }
          state.state = 'on';
          await round(true);
          announce();
          return status();
        }
        case 'device_sync_preview': {
          if (state.state !== 'off') throw wrongState('합치기 전에만 미리 볼 수 있습니다.');
          pairedWithToken();
          await reach();
          return preview();
        }
        case 'device_sync_start_from_server':
        case 'device_sync_match_server': {
          const start = command === 'device_sync_start_from_server';
          const allowed = start ? state.state === 'off' : ['choose', 'stopped', 'on', 'paused'].includes(state.state);
          if (!allowed) throw wrongState(start ? '서버 자료로 시작은 합치기 전에만 고를 수 있습니다.' : stateMessage() ?? '먼저 Rhythm 계정에 로그인하고 합치기를 눌러 주세요.');
          pairedWithToken();
          await reach();
          backUp(start ? 'start-from-server' : 'match-server');
          Object.assign(state, { state: 'on', problem: null, pending: 0 });
          wrote(preview().server_records);
          await round(false);
          announce();
          return status();
        }
        case 'device_sync_upload_restored': {
          if (state.state !== 'choose') throw wrongState('백업을 복원해 고르기를 기다릴 때만 이 기기의 자료를 서버에 올릴 수 있습니다.');
          pairedWithToken();
          await reach();
          state.serverBackups += 1;
          Object.assign(state, { state: 'on', problem: null, pending: state.pending + (options.uploadMarks ?? 3) });
          wrote(preview().server_only);
          await round(false);
          announce();
          return status();
        }
        case 'device_sync_check': {
          // commands.rs check: on or paused; a round first when on; then round/choices.rs compare.
          if (state.state !== 'on' && state.state !== 'paused') throw wrongState('기기 동기화가 켜져 있거나 일시 중지일 때만 확인할 수 있습니다.');
          pairedWithToken();
          if (state.state === 'on') await round(false);
          await reach();
          const records = preview().server_records;
          const answer: DeviceSyncCheck = {
            result: state.pending > 0 ? 'unsettled' : options.check?.result ?? 'same',
            local_records: options.check?.local_records ?? records, server_records: options.check?.server_records ?? records,
            cursor: 40, head: 40, pending: state.pending,
          };
          return answer;
        }
        case 'device_sync_now': {
          if (state.state !== 'on') throw wrongState(stateMessage() ?? '먼저 Rhythm 계정에 로그인하고 합치기를 눌러 주세요.');
          await round(false);
          announce();
          return status();
        }
        case 'device_sync_pause': {
          const paused = Boolean(args.paused);
          if (paused ? state.state !== 'on' : state.state !== 'paused') throw wrongState(paused ? '기기 동기화가 켜져 있을 때만 일시 중지할 수 있습니다.' : '일시 중지한 기기 동기화만 다시 켤 수 있습니다.');
          state.state = paused ? 'paused' : 'on';
          if (!paused) state.problem = null;
          announce();
          return status();
        }
        case 'device_sync_conflicts': return conflicts(args?.limit);
        case 'device_sync_revert_conflict': {
          const entry = state.conflicts.find((other) => other.id === args.id);
          if (!entry) throw error('not_found', '그 충돌 기록을 찾지 못했습니다. 목록을 다시 불러와 주세요.');
          if (entry.reverted_at) throw error('cannot_revert', '이미 내 값으로 되돌렸습니다.');
          if (entry.field === null) throw error('cannot_revert', '다른 기기에서 지운 항목은 되살리지 않습니다.');
          if (!entry.revertible) throw error('cannot_revert', '이 기기에 그 항목이 없어 되돌릴 수 없습니다.');
          if (options.refuseRevert?.includes(entry.id)) throw error('cannot_revert', '되돌리면 다른 일정이나 자료와 맞지 않아 되돌리지 못했습니다.');
          entry.reverted_at = tick();
          entry.revertible = false;
          state.pending += 1;
          emit('device-sync://changed', { pulled: 0, written: 1, pushed: 0, conflicts: 0, replan: [], overlapping_terms: [] });
          announce();
          return conflicts(args?.limit);
        }
        case 'device_sync_devices': {
          pairedWithToken();
          await reach();
          return devices();
        }
        case 'device_sync_revoke_device': {
          if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(String(args.id))) throw invalid([{ path: 'id', message: '기기를 다시 골라 주세요.' }]);
          pairedWithToken();
          await reach();
          const device = state.devices.find((other) => other.id === args.id);
          if (!device) throw error('not_found', '그 기기를 서버에서 찾지 못했습니다.');
          if (device.id === state.thisDevice) throw error('this_device', '이 기기는 로그아웃으로 끊어 주세요.');
          device.revoked_at ??= tick();
          return devices();
        }
        case 'device_sync_disconnect': {
          if (!state.origin) return status();
          // Unreachable, or revoked already: the device leaves anyway.
          if (state.state !== 'revoked' && state.tokenSaved && !state.offline) {
            if (options.delay) await wait(options.delay);
            const self = me();
            if (self && !self.revoked_at) self.revoked_at = tick();
          }
          Object.assign(state, { state: 'off', paired: false, origin: null, tokenSaved: false, pending: 0, problem: null, lastSuccessAt: null, lastAttemptAt: null, conflicts: [], thisDevice: null });
          // 로그아웃: the account key goes with the token.
          Object.assign(state, { login: null, serverKey: null, keyRefused: false, keyForgotten: false, serverCampus: null });
          announce();
          return status();
        }
        case 'device_sync_account_login':
        case 'device_sync_account_redeem': {
          const redeeming = command === 'device_sync_account_redeem';
          const issues: { path: string; message: string }[] = [];
          // commands/account.rs: no address from the screen; a login goes to the account server, an
          // invitation on a logged-in device to the server it is logged in to.
          const origin = redeeming && state.origin !== null ? state.origin : accountServer;
          const name = accountName(String(args.account ?? ''));
          if (name === null) issues.push({ path: 'account', message: BAD_ACCOUNT });
          const code = redeeming ? canonical(String(args.code ?? '')) : null;
          if (redeeming && !code) issues.push({ path: 'code', message: '초대 코드는 운영자가 알려 준 10자(예: ABCDE-FGHJK)입니다.' });
          const password = String(args.password ?? '');
          const passwordIssue = checkPassword(password, redeeming);
          if (passwordIssue) issues.push({ path: 'password', message: passwordIssue });
          const device = deviceName(String(args.name ?? ''));
          if (device === null) issues.push({ path: 'name', message: '기기 이름은 64자 이내로, 줄바꿈 없이 입력해 주세요.' });
          if (issues.length || !name || !device || (redeeming && !code)) throw invalid(issues);
          // A reset invitation on the device logged in to that account keeps its key and its pairing.
          const kept = redeeming && state.origin === origin && state.state !== 'revoked' && state.login?.name === name && state.tokenSaved;
          if (!kept && (state.origin !== null || state.state !== 'off')) throw error('already_paired', '이미 Rhythm 계정에 로그인했습니다. 다른 계정으로 로그인하려면 먼저 로그아웃해 주세요.');
          if (!state.tokenStorage) throw problem('no_token_store');
          if (options.delay) await wait(options.delay);
          if (state.offline) throw OFFLINE;
          if (!state.accounts) throw error('not_account_server', '이 서버는 Rhythm 계정을 받지 않습니다.');
          // Argon2id on the device, then the server's answer.
          if (options.deriveMs) await wait(options.deriveMs);
          const entry = state.accounts.find((other) => other.name === name);
          if (redeeming) {
            if (state.wrongInvites >= 10) throw error('invite_locked', '틀린 초대 코드가 많아 막았습니다. 운영자에게 새 초대 코드를 받아 주세요.');
            if (!entry || entry.disabled || !entry.invite || entry.invite !== code) {
              state.wrongInvites += 1;
              throw error('invite_failed', '초대 코드가 맞지 않거나, 이미 썼거나, 7일이 지났습니다. 아이디와 초대 코드를 확인해 주세요.');
            }
          } else {
            if ((state.failedLogins[name] ?? 0) >= 5) throw error('login_locked', '로그인에 여러 번 실패해 잠시 막았습니다. 잠시 뒤에 다시 시도해 주세요.');
            if (!entry || entry.disabled || entry.password === null || entry.password !== password) {
              state.failedLogins[name] = (state.failedLogins[name] ?? 0) + 1;
              throw error('login_failed', '아이디나 비밀번호가 맞지 않습니다.');
            }
            state.failedLogins[name] = 0;
          }
          const id = newId();
          const at = tick();
          if (redeeming) {
            // A reset taken without the account's key: a new key, the other devices revoked.
            if (!kept && entry!.password !== null) for (const other of state.devices) other.revoked_at ??= at;
            Object.assign(entry!, { password, invite: null });
            state.failedLogins[name] = 0;
          }
          if (kept) {
            const old = me();
            if (old) old.revoked_at ??= at;
            state.devices.push({ id, name: state.deviceName ?? device, paired_at: at, last_seen_at: at, revoked_at: null });
            state.thisDevice = id;
            announce();
            return status();
          }
          state.devices = state.devices.filter((other) => other.id !== state.thisDevice);
          state.devices.push({ id, name: device, paired_at: at, last_seen_at: at, revoked_at: null });
          Object.assign(state, { thisDevice: id, paired: true, origin, deviceName: device, tokenSaved: true, problem: null, lastSuccessAt: null, lastAttemptAt: null, conflicts: [] });
          Object.assign(state, { login: { name, supply: true }, serverKey: 'held', keyRefused: false });
          if (options.pairRejoins) Object.assign(state, { state: 'choose', chooseReason: 'rejoined' });
          announce();
          return status();
        }
        case 'device_sync_account_change_password': {
          const issues: { path: string; message: string }[] = [];
          const current = String(args.current ?? '');
          const password = String(args.password ?? '');
          const currentIssue = checkPassword(current, false);
          if (currentIssue) issues.push({ path: 'current', message: currentIssue });
          const passwordIssue = checkPassword(password, true);
          if (passwordIssue) issues.push({ path: 'password', message: passwordIssue });
          if (issues.length) throw invalid(issues);
          const entry = loggedIn();
          await reach();
          if (options.deriveMs) await wait(2 * options.deriveMs);
          if (entry.password !== current) {
            state.failedLogins[entry.name] = (state.failedLogins[entry.name] ?? 0) + 1;
            throw error('wrong_password', '지금 비밀번호가 맞지 않습니다.', [{ path: 'current', message: '지금 비밀번호가 맞지 않습니다.' }]);
          }
          entry.password = password;
          return status();
        }
        case 'device_sync_account_forget_key': {
          loggedIn();
          await reach();
          state.serverKey = 'needed';
          state.login!.supply = false;
          state.keyForgotten = true;
          announce();
          return status();
        }
        case 'device_sync_account_supply_key': {
          loggedIn();
          state.login!.supply = true;
          await reach();
          if (state.keyRefused) {
            state.serverKey = 'needed';
            announce();
            throw error('key_mismatch', '이 기기의 계정 열쇠가 서버의 것과 다릅니다. 로그아웃한 뒤 다시 로그인해 주세요.');
          }
          state.serverKey = 'held';
          state.keyForgotten = false;
          announce();
          return status();
        }
        // server_alerts.rs (B38): a logged-in device's switches are the account's.
        case 'device_sync_server_checks':
          return copy({ on_server: onAccount(), ...state.checks, feed_alerts: onAccount() && options.feedAlerts === true });
        case 'device_sync_server_checks_set': {
          if (!onAccount()) throw error('not_logged_in', 'Rhythm 계정으로 로그인한 기기에서만 할 수 있습니다.');
          const input = args.input;
          state.checks = { replan_detection: input.replanDetection, overload_check: input.overloadCheck, server_alerts: input.serverAlerts };
          return copy({ on_server: true, ...state.checks, feed_alerts: options.feedAlerts === true });
        }
        // push_opened.rs (F2a): the tapped push's target, taken once, with the notice it names here.
        case 'device_sync_push_opened': {
          if (!phone) throw error('phone_only', PHONE_ONLY);
          const target = tapped;
          tapped = null;
          if (target === null) return null;
          const key = target.startsWith('notice/') ? target.slice('notice/'.length) : null;
          return { target, document_id: key !== null ? options.pushNotices?.[key] ?? null : null };
        }
        // commands/push.rs (N5): the phone's switch; a desktop has none.
        case 'device_sync_push_status':
          return pushStatus();
        case 'device_sync_push_set': {
          if (!phone) throw error('phone_only', PHONE_ONLY);
          if (args.enabled) {
            const reason = pushUnavailable();
            if (reason) throw error('push_unavailable', reason);
            if (!onAccount()) throw error('push_unavailable', PUSH_TEXT.loggedOut);
            await reach();
            if (!state.push.served) throw error('push_unavailable', PUSH_TEXT.notServed);
            if (state.push.refuse) { state.push.refuse = false; throw error('push_failed', 'Firebase가 이 휴대폰의 알림 토큰을 주지 않았습니다. 잠시 뒤 다시 시도해 주세요.'); }
            Object.assign(state.push, { enabled: true, registered: true });
            state.checks.server_alerts = true;
          } else {
            if (onAccount() && !state.offline) state.push.registered = false;
            state.push.enabled = false;
          }
          return pushStatus();
        }
        default:
          throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };

    const transform = internals.transformCallback;
    internals.transformCallback = (callback: any, once?: boolean) => {
      const id = transform(callback, once);
      callbacks.set(id, callback);
      return id;
    };
    const base = internals.invoke;
    internals.invoke = async (command: string, args: any = {}, ...rest: unknown[]) => {
      if (command.startsWith('device_sync_')) {
        fixture.calls.push({ command, args: copy(args) });
        return handle(command, args);
      }
      const answer = await base(command, args, ...rest);
      if (command === 'plugin:event|listen' && listeners.has(args.event)) listeners.get(args.event)?.set(answer, args.handler);
      if (command === 'plugin:event|unlisten' && listeners.has(args.event)) listeners.get(args.event)?.delete(args.eventId);
      return answer;
    };
    pageWindow.__deviceSyncFixture = {
      state: () => copy(state),
      change: (changes: Partial<DeviceSyncFixtureState>, quiet: boolean) => { Object.assign(state, copy(changes)); if (!quiet) announce(); },
      changed: (changed: DeviceSyncChanged) => emit('device-sync://changed', changed),
      pushOpened: (target: string) => { tapped = target; emit('device-sync://push-opened', target); },
      pushListening: () => (listeners.get('device-sync://push-opened')?.size ?? 0) > 0,
      failNext: (command: string, failure: DeviceSyncError) => { failNext[command] = failure; },
      listening: () => ['device-sync://status', 'device-sync://changed'].every((event) => (listeners.get(event)?.size ?? 0) > 0),
    };
  }, options);
}

/** What the mocked backend and server keep: never a token, and no code a person typed. */
export async function deviceSyncState(page: Page): Promise<DeviceSyncFixtureState> {
  return page.evaluate(() => (window as any).__deviceSyncFixture.state());
}

/** A change the window did not make (a round of the loop, another device), announced as `device-sync://status` unless `quiet`. */
export async function changeDeviceSync(page: Page, changes: Partial<DeviceSyncFixtureState>, quiet = false) {
  await page.evaluate(({ changes, quiet }) => (window as any).__deviceSyncFixture.change(changes, quiet), { changes, quiet });
}

/** A round wrote records here: `device-sync://changed`. */
export async function emitDeviceSyncChanged(page: Page, changed: Partial<DeviceSyncChanged> = {}) {
  await page.evaluate((changed) => (window as any).__deviceSyncFixture.changed(changed), { pulled: 1, written: 1, pushed: 0, conflicts: 0, replan: [], overlapping_terms: [], ...changed });
}

/** A tap on a server push's notification on the phone: the page hears its target (push_android.rs `opened`). */
export async function emitPushOpened(page: Page, target: string) {
  await expect.poll(() => page.evaluate(() => (window as any).__deviceSyncFixture.pushListening())).toBe(true);
  await page.evaluate((target) => (window as any).__deviceSyncFixture.pushOpened(target), target);
}

/** Fails the command's next call with `failure`, after the page has loaded. */
export async function failDeviceSyncNext(page: Page, command: string, failure: DeviceSyncError) {
  await page.evaluate(({ command, failure }) => (window as any).__deviceSyncFixture.failNext(command, failure), { command, failure });
}

/** Whether the window listens for both device sync events. */
export async function deviceSyncListening(page: Page): Promise<boolean> {
  return page.evaluate(() => (window as any).__deviceSyncFixture.listening());
}

/** A conflict log entry: a task's title this device lost, unless overridden. */
export function syncConflict(overrides: Partial<DeviceSyncConflict> = {}): DeviceSyncConflict {
  return {
    id: 1, kind: 'task', label: '할 일', title: '자료구조 과제', key: ['0193a5f0-1111-7000-8000-000000000001'],
    field: 'title', mine: '자료구조 과제 (내 기기)', kept: '자료구조 과제', at: '2026-11-24T00:30:00.000Z',
    reverted_at: null, revertible: true, ...overrides,
  };
}

/** The password the fixture's account has unless a test gives another (a fake value). */
export const ACCOUNT_PASSWORD = '오래 기억할 비밀번호';

/** An account of the account server: 아이디 minji with ACCOUNT_PASSWORD, unless overridden. */
export function syncAccount(overrides: Partial<DeviceSyncFixtureAccount> = {}): DeviceSyncFixtureAccount {
  return { name: 'minji', password: ACCOUNT_PASSWORD, invite: null, ...overrides };
}

/** Another device of the server. */
export function syncDevice(overrides: Partial<Omit<DeviceSyncDevice, 'current'>> = {}): Omit<DeviceSyncDevice, 'current'> {
  return {
    id: '0193a5f0-2222-7000-8000-000000000002', name: '집 데스크톱', paired_at: '2026-11-18T09:00:00.000Z',
    last_seen_at: '2026-11-23T22:10:00.000Z', revoked_at: null, ...overrides,
  };
}
