<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import type { DeviceSyncCheck, DeviceSyncConflict, DeviceSyncDevice, DeviceSyncPreview, DeviceSyncStatus, PlatformCapabilities } from './types';
  import { archiveDate } from './archive-format';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import { accountError, checkText, choiceDone, chooseInsteadQuestion, conflictText, cutText, deviceSyncError, deviceSyncFailure, forgets, isDeviceSyncStatus, mergeQuestion, MIN_ACCOUNT_PASSWORD, newPasswordIssues, previewKindText, previewText, privacyText, serverWork, startQuestion, stateLabel, stateNeedsPerson, stateTone, type DeviceSyncChoice as Choice } from './device-sync';
  import DeviceSyncChoice from './DeviceSyncChoice.svelte';
  import Hint from './Hint.svelte';
  import PasswordField from './PasswordField.svelte';
  import { backLayer } from './back';
  import { isAndroid, isLinux } from './platform';

  // 설정 › 기기 동기화 (PHASE5-PLAN §2.7, task C25; DECISIONS D55): a settings
  // pane of the data layer, not an extension. While sync is off it says what
  // would leave the device and what never does (§2.9), logs in to a Rhythm 계정
  // (the only way to join, DECISIONS U48: no pairing, no address to type) and
  // then merges this device's records with the account's (합치기). Once on:
  // the status, 지금 동기화, 일시 중지, the conflict list with 내 값으로
  // 되돌리기, the account's devices and 로그아웃. While off only the status is
  // read: nothing here reaches the server before the person logs in (I1); the
  // token never reaches this window.
  // 합치기 and 서버 자료로 시작 read the merge preview first (a press, since it
  // asks the server) and confirm with what it found. 고르기 필요 (after a
  // restore here or of the server) and 멈춤 open the choice dialog
  // (DeviceSyncChoice.svelte, task C26). `onupdate` opens the app's update.
  // While on or paused, 서버와 같은지 확인 (task Z4) compares this device's
  // records with the server's (device_sync_check: a round first when on); when
  // they differ with nothing left to send or pull, it offers 이 기기를 서버에
  // 맞추기 through the same dialog.
  // Rhythm 계정 (PHASE8-PLAN §2.8, task C34 over B34's commands): while not
  // logged in, the pane opens on the account's form: 아이디 and 비밀번호, or the
  // operator's 초대 코드 and a new password typed twice (합치기 next).
  // Every password field empties when an answer comes, whatever it was, and
  // none is sent before the screen's own checks pass; Argon2id takes a few
  // seconds, shown while it runs. Logged in, the pane adds the account, 서버
  // 작업 (whether the account's core holds the key), the line saying sync is
  // cut, how another device logs in, 비밀번호 바꾸기, a reset invitation taken
  // on this logged-in device, 서버에서 열쇠 지우기 / 열쇠 보내기, and 로그아웃.
  let { desktop, onupdate }: { desktop: boolean; onupdate?: () => void } = $props();

  const CONFLICT_PREVIEW = 10;
  // The conflict list reads this many of the newest entries at a time.
  const CONFLICT_PAGE = 200;
  const STATUS_EVENT = 'device-sync://status';
  const CHANGED_EVENT = 'device-sync://changed';

  // Where an answer is shown: next to the part of the pane that asked.
  type Place = 'status' | 'check' | 'account' | 'merge' | 'conflicts' | 'devices' | 'keys' | 'leave';

  let status = $state<DeviceSyncStatus | null>(null);
  let loading = $state(true);
  let loadError = $state('');
  let busy = $state(false);
  let running = $state('');
  let error = $state('');
  let errorAt = $state<Place>('status');
  let feedback = $state('');
  let feedbackAt = $state<Place>('status');
  // Field messages of the last refusal, by the command's issue path, and its code.
  let issues = $state<Record<string, string>>({});
  let refused = '';
  // The phone names itself by default (PHASE6-PLAN §2.11); the desktop asks for a name. `invite` is
  // the operator's 초대 코드.
  let form = $state({ name: isAndroid ? 'Android 휴대폰' : '', account: '', password: '', confirm: '', invite: '' });
  // While not logged in: 로그인, or 초대 코드로 시작.
  let start = $state<'login' | 'redeem'>('login');
  // A logged-in device's open form: 비밀번호 바꾸기, or a reset invitation (비밀번호를 잊었을 때).
  let passwordForm = $state<'change' | 'reset' | null>(null);
  let change = $state({ current: '', password: '', confirm: '', code: '' });
  // Why Linux's Secret Service cannot keep the token now (missing or locked).
  let storeReason = $state('');
  // The last 합치기 미리 보기 read, while paired with sync off.
  let preview = $state<DeviceSyncPreview | null>(null);
  // The choice dialog is open; `fromCheck`: on a check that found this device different.
  let choosing = $state(false);
  let fromCheck = $state(false);
  // What 서버와 같은지 확인 found last, while sync is on or paused.
  let checked = $state<DeviceSyncCheck | null>(null);
  let conflicts = $state<DeviceSyncConflict[] | null>(null);
  let conflictsError = $state('');
  let allConflicts = $state(false);
  // How many of the newest entries the list reads: 이전 기록 더 불러오기 asks for more.
  let conflictLimit = $state(CONFLICT_PAGE);
  let devices = $state<DeviceSyncDevice[] | null>(null);
  let now = $state(Date.now());
  let accountField = $state<HTMLInputElement>();
  let inviteField = $state<HTMLInputElement>();
  let accountNameField = $state<HTMLInputElement>();
  let passwordField = $state<PasswordField>();
  let confirmField = $state<PasswordField>();
  let currentField = $state<PasswordField>();
  let newPasswordField = $state<PasswordField>();
  let newConfirmField = $state<PasswordField>();
  let resetCodeField = $state<HTMLInputElement>();
  let passwordButton = $state<HTMLButtonElement>();
  let resetButton = $state<HTMLButtonElement>();
  let keyButton = $state<HTMLButtonElement>();
  let mergeButton = $state<HTMLButtonElement>();
  let nowButton = $state<HTMLButtonElement>();
  let pauseButton = $state<HTMLButtonElement>();
  let chooseButton = $state<HTMLButtonElement>();
  let matchButton = $state<HTMLButtonElement>();
  let conflictsTitle = $state<HTMLElement>();
  let disposed = false;
  // Counts conflict reads, so an older answer never replaces a newer one.
  let conflictReads = 0;

  // Past 합치기: rounds run, or wait on the person (paused, 고르기, 업데이트, 폐기, 멈춤).
  let joined = $derived(status !== null && status.paired && status.state !== 'off');
  let canJoin = $derived(status !== null && !status.paired && status.state === 'off' && status.token_storage);
  let alert = $derived(status !== null && stateNeedsPerson(status));
  let account = $derived(status?.paired ? status.account ?? null : null);
  let work = $derived(status ? serverWork(status) : null);
  // A login, an invitation or a password change is running: Argon2id takes a few seconds.
  let deriving = $derived(['login', 'redeem', 'password', 'reset'].includes(running));
  let shownConflicts = $derived(conflicts ? (allConflicts ? conflicts : conflicts.slice(0, CONFLICT_PREVIEW)) : []);
  // The log may hold older entries than the list read (it keeps every one not reverted for 30 days).
  let moreConflicts = $derived(conflicts !== null && conflicts.length >= conflictLimit);
  let summary = $derived.by(() => {
    if (!status || !joined) return '';
    const parts = [status.last_success_at ? `마지막 동기화 ${when(status.last_success_at)}` : '아직 동기화하지 않았습니다', `보내지 않은 변경 ${status.pending.toLocaleString('ko-KR')}개`];
    if (status.conflicts) parts.push(`되돌리지 않은 충돌 ${status.conflicts.toLocaleString('ko-KR')}개`);
    return parts.join(' · ');
  });

  onMount(() => {
    if (!desktop) { loading = false; return; }
    void load();
    if (isLinux) void invoke<PlatformCapabilities>('platform_capabilities').then((value) => { if (!disposed) storeReason = value.credentials?.reason ?? ''; }).catch(() => {});
    const unlisten: (() => void)[] = [];
    const subscribe = (event: string, handle: (payload: unknown) => void) => {
      void listen(event, (message) => handle(message.payload)).then((stop) => { if (disposed) stop(); else unlisten.push(stop); }).catch(() => { /* The pane still reads the status after each action. */ });
    };
    subscribe(STATUS_EVENT, statusArrived);
    // A round wrote records here, or a value was reverted: the conflict list may have grown.
    subscribe(CHANGED_EVENT, () => { if (joined) void readConflicts(); });
    return () => { disposed = true; for (const stop of unlisten) stop(); };
  });

  // 동기화가 끊겼습니다 · 마지막 동기화 N분 전 counts on while it shows.
  $effect(() => {
    if (!account?.disconnected) return;
    now = Date.now();
    const timer = window.setInterval(() => { now = Date.now(); }, 30_000);
    return () => window.clearInterval(timer);
  });

  // An open password form is a layer the phone's back button closes.
  $effect(() => {
    if (passwordForm) return backLayer(() => void closePasswordForm());
  });

  function when(value: string): string {
    return archiveDate(value, clock.format);
  }

  function show(place: Place, message: string) {
    feedback = message;
    feedbackAt = place;
  }

  // Takes a status the backend returned or announced, and what follows from it.
  function adopt(next: DeviceSyncStatus) {
    const before = status;
    status = next;
    if (!next.paired || next.state !== 'off') preview = null;
    if (next.state !== 'on' && next.state !== 'paused') checked = null;
    if (!next.paired || !next.account || next.state === 'revoked') passwordForm = null;
    if (!next.paired) {
      conflicts = null;
      devices = null;
      return;
    }
    if (next.state === 'off') return;
    if (conflicts === null || before?.state === 'off' || before?.conflicts !== next.conflicts) void readConflicts();
  }

  function statusArrived(payload: unknown) {
    if (!disposed && status && isDeviceSyncStatus(payload)) adopt(payload);
  }

  async function load() {
    loading = true;
    loadError = '';
    try {
      const next = await invoke<DeviceSyncStatus>('device_sync_status');
      if (!disposed) adopt(next);
    } catch (reason) {
      if (!disposed) loadError = deviceSyncError(reason);
    } finally {
      if (!disposed) loading = false;
    }
  }

  async function reread() {
    try {
      const next = await invoke<DeviceSyncStatus>('device_sync_status');
      if (!disposed) adopt(next);
    } catch { /* the refusal already says what went wrong */ }
  }

  async function readConflicts() {
    const read = ++conflictReads;
    try {
      const list = await invoke<DeviceSyncConflict[]>('device_sync_conflicts', { limit: conflictLimit });
      if (!disposed && read === conflictReads) { conflicts = list; conflictsError = ''; }
    } catch (reason) {
      if (!disposed && read === conflictReads) conflictsError = deviceSyncError(reason);
    }
  }

  // Runs one command. A refusal shows its field messages (or its message, in
  // `describe`'s words) at `place` and, unless only the input was wrong,
  // reads the status again.
  async function run<T>(place: Place, kind: string, work: () => Promise<T>, done: (value: T) => void, describe: (reason: unknown) => string = deviceSyncError): Promise<boolean> {
    if (busy) return false;
    busy = true;
    running = kind;
    error = '';
    feedback = '';
    issues = {};
    refused = '';
    try {
      const value = await work();
      if (disposed) return false;
      done(value);
      return true;
    } catch (reason) {
      if (disposed) return false;
      refused = deviceSyncFailure(reason)?.code ?? '';
      const fields = deviceSyncFailure(reason)?.issues ?? [];
      issues = Object.fromEntries(fields.map((issue) => [issue.path, issue.message]));
      if (!fields.length) { error = describe(reason); errorAt = place; }
      if (refused !== 'validation_failed') await reread();
      return false;
    } finally {
      if (!disposed) { busy = false; running = ''; }
    }
  }

  // The first field with a message, in the order the open form shows them.
  async function focusFirst(fields: [string, { focus(): void } | undefined][]) {
    await tick();
    fields.find(([path]) => issues[path])?.[1]?.focus();
  }

  // ---- Rhythm 계정 (task C34) ----

  type Fields = [string, { focus(): void } | undefined][];
  const loginFields = (): Fields => [['account', accountField], ['password', passwordField], ['name', accountNameField]];
  const redeemFields = (): Fields => [['account', accountField], ['code', inviteField], ['password', passwordField], ['confirm', confirmField], ['name', accountNameField]];

  // What the screen refused before sending anything, by field.
  function refuseHere(missing: Record<string, string>) {
    error = '';
    feedback = '';
    issues = missing;
  }

  // 로그인 ↔ 초대 코드로 시작: the 아이디 and the device's name stay; focus goes to the first empty field.
  async function switchStart() {
    if (busy) return;
    start = start === 'login' ? 'redeem' : 'login';
    refuseHere({});
    form.password = '';
    form.confirm = '';
    await tick();
    const order: [string, { focus(): void } | undefined][] = [[form.account, accountField], ...(start === 'redeem' ? [[form.invite, inviteField] as [string, HTMLInputElement | undefined]] : []), ['', passwordField]];
    order.find(([value]) => !value.trim())?.[1]?.focus();
  }

  // Where a login or an invitation leaves the person: 합치기 next, or 고르기 when the server went back
  // to a backup since the base this device kept (DECISIONS D70).
  function joinedSaid(next: DeviceSyncStatus, said: string) {
    if (next.state === 'choose') show('status', `${said} 로그아웃한 사이 서버를 백업으로 되돌려, 이어 갈 방법을 골라야 합니다.`);
    else show('merge', said);
  }

  async function afterJoin(joined: boolean, fields: Fields, retype: string[], again: { focus(): void } | undefined) {
    await tick();
    if (joined) (status?.state === 'choose' ? chooseButton : mergeButton)?.focus();
    else if (retype.includes(refused)) again?.focus();
    else await focusFirst(fields);
  }

  // 로그인: only what Argon2id derives leaves the device, for the account server the app names (DECISIONS
  // U48: no address to type); the password field empties with the answer.
  async function login(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !canJoin) return;
    const missing: Record<string, string> = {};
    if (!form.account.trim()) missing.account = '아이디를 입력해 주세요.';
    if (!form.password) missing.password = '비밀번호를 입력해 주세요.';
    if (!form.name.trim()) missing.name = '기기 이름을 입력해 주세요.';
    if (Object.keys(missing).length) { refuseHere(missing); await focusFirst(loginFields()); return; }
    const { account, password, name } = form;
    const joined = await run('account', 'login', () => invoke<DeviceSyncStatus>('device_sync_account_login', { account, password, name }), (next) => {
      adopt(next);
      joinedSaid(next, '로그인했습니다.');
    }, accountError);
    form.password = '';
    await afterJoin(joined, loginFields(), ['login_failed', 'login_locked'], passwordField);
  }

  // 초대 코드로 시작: the operator's code and a new password typed twice. The code never shows again once sent.
  async function redeem(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !canJoin) return;
    const missing: Record<string, string> = {};
    if (!form.account.trim()) missing.account = '아이디를 입력해 주세요.';
    if (!form.invite.trim()) missing.code = '초대 코드를 입력해 주세요.';
    Object.assign(missing, newPasswordIssues(form.password, form.confirm));
    if (!form.name.trim()) missing.name = '기기 이름을 입력해 주세요.';
    if (Object.keys(missing).length) { refuseHere(missing); await focusFirst(redeemFields()); return; }
    const { account, invite: code, password, name } = form;
    form.invite = '';
    const joined = await run('account', 'redeem', () => invoke<DeviceSyncStatus>('device_sync_account_redeem', { account, code, password, name }), (next) => {
      adopt(next);
      joinedSaid(next, '초대 코드로 계정을 시작했습니다.');
    }, accountError);
    form.password = '';
    form.confirm = '';
    await afterJoin(joined, redeemFields(), ['invite_failed', 'invite_locked'], inviteField);
  }

  async function openPasswordForm(which: 'change' | 'reset') {
    if (busy) return;
    if (passwordForm === which) { await closePasswordForm(); return; }
    passwordForm = which;
    change = { current: '', password: '', confirm: '', code: '' };
    refuseHere({});
    await tick();
    (which === 'change' ? currentField : resetCodeField)?.focus();
  }

  // 취소, Escape or the back button: nothing was sent; focus goes back to the form's button.
  async function closePasswordForm() {
    if (busy) return;
    const which = passwordForm;
    passwordForm = null;
    change = { current: '', password: '', confirm: '', code: '' };
    issues = {};
    await tick();
    (which === 'reset' ? resetButton : passwordButton)?.focus();
  }

  // Escape in an open password form closes it as 취소 does.
  function escapeCloses(node: HTMLElement) {
    const handle = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !busy) { event.preventDefault(); void closePasswordForm(); }
    };
    node.addEventListener('keydown', handle);
    return () => node.removeEventListener('keydown', handle);
  }

  // 비밀번호 바꾸기: the current password and the new one, at once; the account key stays.
  async function changePassword(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !account || passwordForm !== 'change') return;
    const missing: Record<string, string> = {};
    if (!change.current) missing.current = '지금 비밀번호를 입력해 주세요.';
    Object.assign(missing, newPasswordIssues(change.password, change.confirm));
    if (!missing.password && !missing.confirm && change.current && change.password === change.current) missing.password = '새 비밀번호가 지금 비밀번호와 같습니다.';
    const fields: Fields = [['current', currentField], ['password', newPasswordField], ['confirm', newConfirmField]];
    if (Object.keys(missing).length) { refuseHere(missing); await focusFirst(fields); return; }
    const { current, password } = change;
    const changed = await run('keys', 'password', () => invoke<DeviceSyncStatus>('device_sync_account_change_password', { current, password }), (next) => {
      adopt(next);
      passwordForm = null;
      show('keys', '비밀번호를 바꿨습니다. 다른 기기는 로그인한 채로 남고, 다음에 로그인할 때 새 비밀번호를 씁니다.');
    }, accountError);
    change = { ...change, current: '', password: '', confirm: '' };
    await tick();
    if (changed) passwordButton?.focus();
    else await focusFirst(fields);
  }

  // A reset invitation (account invite --reset) taken on this logged-in device: its account key stays,
  // so the server keeps what was entrusted to it and the other devices stay logged in (B34).
  async function resetPassword(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !account || !status?.paired || passwordForm !== 'reset') return;
    const missing: Record<string, string> = {};
    if (!change.code.trim()) missing.code = '초대 코드를 입력해 주세요.';
    Object.assign(missing, newPasswordIssues(change.password, change.confirm));
    const fields: Fields = [['code', resetCodeField], ['password', newPasswordField], ['confirm', newConfirmField]];
    if (Object.keys(missing).length) { refuseHere(missing); await focusFirst(fields); return; }
    // The backend sends it to the server this device is logged in to.
    const request = { account: account.name, code: change.code, password: change.password, name: status.device_name ?? '' };
    change.code = '';
    const reset = await run('keys', 'reset', () => invoke<DeviceSyncStatus>('device_sync_account_redeem', request), (next) => {
      adopt(next);
      passwordForm = null;
      show('keys', '새 비밀번호를 정했습니다. 이 기기의 계정 열쇠를 그대로 써서, 서버에 맡긴 것과 다른 기기의 로그인이 남아 있습니다.');
    }, accountError);
    change = { ...change, password: '', confirm: '' };
    await tick();
    if (reset) resetButton?.focus();
    else if (refused === 'invite_failed' || refused === 'invite_locked') resetCodeField?.focus();
    else await focusFirst(fields);
  }

  // 서버에서 열쇠 지우기 (after a confirmation) or 열쇠 보내기: one button whose words flip, so focus stays.
  async function toggleKey() {
    if (busy || !account) return;
    let done = false;
    if (forgets(account)) {
      let confirmed = false;
      try {
        confirmed = await confirmAction(`서버가 메모리에 둔 계정 열쇠를 지웁니다. 열쇠가 필요한 서버 작업은 이 계정의 기기에서 열쇠 보내기를 누를 때까지 멈춥니다. 로그인한 다른 기기도 그때까지 열쇠를 보내지 않습니다. 계속할까요?`, '열쇠 지우기');
      } catch { confirmed = false; }
      if (!confirmed || disposed) return;
      done = await run('keys', 'forget', () => invoke<DeviceSyncStatus>('device_sync_account_forget_key'), (next) => {
        adopt(next);
        show('keys', '서버에서 계정 열쇠를 지웠습니다. 이 계정의 기기에서 열쇠 보내기를 누를 때까지 아무 기기도 열쇠를 보내지 않습니다.');
      }, accountError);
    } else {
      done = await run('keys', 'supply', () => invoke<DeviceSyncStatus>('device_sync_account_supply_key'), (next) => {
        adopt(next);
        show('keys', '서버에 계정 열쇠를 보냈습니다. 동기화하는 동안 서버가 열쇠를 잃으면 이 기기가 다시 보냅니다.');
      }, accountError);
    }
    if (done) { await tick(); keyButton?.focus(); }
  }

  // 합치기 미리 보기: what 합치기 would do, read from the server on a press. Null when it failed (said at 합치기).
  async function readPreview(kind: string): Promise<DeviceSyncPreview | null> {
    let seen: DeviceSyncPreview | null = null;
    await run('merge', kind, () => invoke<DeviceSyncPreview>('device_sync_preview'), (value) => { preview = value; seen = value; });
    return seen;
  }

  // Where a choice's local backup is, after it.
  function backupLine(next: DeviceSyncStatus, before: string): string {
    return next.local_backup ? ` ${before} 자료는 로컬 백업 ‘${next.local_backup.name}’에 있습니다.` : '';
  }

  // Sync is on after a choice; a first round that failed says why beside it.
  function roundProblem(next: DeviceSyncStatus) {
    if (next.problem) { error = `아직 서버와 맞추지 못했습니다. ${next.message ?? ''}`.trim(); errorAt = 'status'; }
  }

  async function merge() {
    if (busy || !status?.paired || status.state !== 'off') return;
    const seen = await readPreview('preview');
    if (!seen || disposed || !status?.paired || status.state !== 'off') return;
    // A base of a server epoch the server left: 합치기 would wait in 고르기, so the person hears that first (DECISIONS D70).
    const instead = seen.waits_for_choice;
    let confirmed = false;
    try {
      confirmed = instead
        ? await confirmAction(chooseInsteadQuestion(status.origin ?? ''), '고르기로 넘어가기')
        : await confirmAction(mergeQuestion(seen, status.origin ?? ''), '합치기');
    } catch { confirmed = false; }
    if (!confirmed || disposed) return;
    let waits = false;
    const merged = await run('merge', 'merge', () => invoke<DeviceSyncStatus>('device_sync_merge'), (next) => {
      adopt(next);
      waits = next.state === 'choose';
      // The server went back to a backup since the base this device kept: nothing was merged (DECISIONS D70).
      if (next.state === 'choose') show('status', `서버를 백업으로 되돌려 합치지 않았습니다. 이어 갈 방법을 골라 주세요.${backupLine(next, '합치기 전의')}`);
      else {
        show('status', `기기 동기화를 켰습니다. 이 기기의 자료와 서버의 자료를 합쳤습니다.${backupLine(next, '합치기 전의')}`);
        roundProblem(next);
      }
    });
    if (!merged) return;
    await tick();
    // Told before, the person goes straight on to the choice (what the merge said, its local backup
    // included, stays beside it); otherwise to it from the pane.
    if (waits && instead) { fromCheck = false; choosing = true; }
    else (waits ? chooseButton : nowButton)?.focus();
  }

  // 서버 자료로 시작: this device's synced records become the server's, after a local backup.
  async function startFromServer() {
    if (busy || !status?.paired || status.state !== 'off') return;
    const seen = await readPreview('start-preview');
    if (!seen || disposed || !status?.paired || status.state !== 'off') return;
    let confirmed = false;
    try {
      confirmed = await confirmAction(startQuestion(seen, status.origin ?? ''), '서버 자료로 시작');
    } catch { confirmed = false; }
    if (!confirmed || disposed) return;
    const started = await run('merge', 'start', () => invoke<DeviceSyncStatus>('device_sync_start_from_server'), (next) => {
      adopt(next);
      show('status', `서버 자료로 시작했습니다.${backupLine(next, '바꾸기 전의')}`);
      roundProblem(next);
    });
    if (started) { await tick(); nowButton?.focus(); }
  }

  function openChoice() {
    if (busy || (status?.state !== 'choose' && status?.state !== 'stopped')) return;
    error = '';
    feedback = '';
    fromCheck = false;
    choosing = true;
  }

  // 서버와 같은지 확인: a round first when on, then the two digests (asks the server, on a press).
  async function checkServer() {
    if (busy || (status?.state !== 'on' && status?.state !== 'paused')) return;
    checked = null;
    await run('check', 'check', () => invoke<DeviceSyncCheck>('device_sync_check'), (value) => { checked = value; });
  }

  // A check found this device different: 이 기기를 서버에 맞추기, in the choice dialog.
  function openMatch() {
    if (busy || checked?.result !== 'different' || (status?.state !== 'on' && status?.state !== 'paused')) return;
    error = '';
    feedback = '';
    fromCheck = true;
    choosing = true;
  }

  // The dialog closed: a choice ran (sync is on), a refusal closed it, or nothing was chosen.
  async function choiceClosed(outcome: { status?: DeviceSyncStatus; choice?: Choice; label?: string; error?: string } | null) {
    choosing = false;
    if (disposed) return;
    // Nothing chosen: focus goes back to what opened it (a pointer press may not have focused it).
    if (!outcome) { await tick(); (fromCheck ? matchButton : chooseButton)?.focus(); return; }
    if (outcome.status && outcome.choice && outcome.label) {
      checked = null;
      adopt(outcome.status);
      show('status', choiceDone(outcome.choice, outcome.status, outcome.label));
      roundProblem(outcome.status);
      // 고르기 goes with the state it answered: focus moves to the round's buttons.
      await tick();
      (nowButton ?? pauseButton)?.focus();
    } else if (outcome.error) {
      error = outcome.error;
      errorAt = 'status';
      await reread();
    }
  }

  async function syncNow() {
    if (busy || status?.state !== 'on') return;
    await run('status', 'now', () => invoke<DeviceSyncStatus>('device_sync_now'), (next) => {
      adopt(next);
      if (next.problem) { error = next.message ?? '이번에는 맞추지 못했습니다.'; errorAt = 'status'; }
      else show('status', next.state === 'on' ? '이 기기와 서버를 맞췄습니다.' : next.message ?? '');
    });
  }

  async function togglePause() {
    if (busy || (status?.state !== 'on' && status?.state !== 'paused')) return;
    const paused = status.state === 'on';
    const changed = await run('status', 'pause', () => invoke<DeviceSyncStatus>('device_sync_pause', { paused }), (next) => {
      adopt(next);
      show('status', paused ? '일시 중지했습니다. 그동안 바뀐 내용은 다시 켤 때 맞춥니다.' : '기기 동기화를 다시 켰습니다.');
    });
    // The button keeps its place and flips its words; 지금 동기화 comes and goes beside it.
    if (changed) { await tick(); pauseButton?.focus(); }
  }

  async function revert(entry: DeviceSyncConflict) {
    if (busy || !entry.revertible) return;
    const reverted = await run('conflicts', 'revert', () => invoke<DeviceSyncConflict[]>('device_sync_revert_conflict', { id: entry.id, limit: conflictLimit }), (list) => {
      conflicts = list;
      show('conflicts', '내 값으로 되돌렸습니다. 다음 동기화 때 서버에 올립니다.');
    });
    if (!reverted && !disposed) await readConflicts();
    // The button goes with the value it put back: focus moves to the list's title.
    await tick();
    conflictsTitle?.focus();
  }

  // 이전 기록 더 불러오기: the next 200 older entries.
  async function moreConflictsPlease() {
    conflictLimit += CONFLICT_PAGE;
    await readConflicts();
  }

  async function loadDevices() {
    if (busy || !joined) return;
    await run('devices', 'devices', () => invoke<DeviceSyncDevice[]>('device_sync_devices'), (list) => { devices = list; });
  }

  async function revokeDevice(device: DeviceSyncDevice) {
    if (busy || device.current || device.revoked_at) return;
    let confirmed = false;
    try {
      confirmed = await confirmAction(`‘${device.name}’ 기기의 연결을 끊습니다. 그 기기는 더 이상 동기화하지 못하고, 다시 쓰려면 다시 로그인해야 합니다. 그 기기의 자료는 지우지 않습니다. 계속할까요?`, '연결 끊기');
    } catch { confirmed = false; }
    if (!confirmed || disposed) return;
    await run('devices', 'revoke', () => invoke<DeviceSyncDevice[]>('device_sync_revoke_device', { id: device.id }), (list) => {
      devices = list;
      show('devices', `‘${device.name}’ 기기의 연결을 끊었습니다.`);
    });
  }

  // 로그아웃 (device_sync_disconnect, 이 기기 연결 끊기: the token and the account key go, the base of
  // the next 합치기 stays, DECISIONS D66).
  async function disconnect() {
    if (busy || !status?.paired) return;
    const leaving = account;
    let confirmed = false;
    try {
      confirmed = await confirmAction('이 기기에서 로그아웃합니다. 서버에 이 기기의 로그인을 끊도록 알리고, 동기화 토큰과 계정 열쇠를 이 기기에서 지웁니다. 이 기기와 서버의 자료는 그대로 남습니다. 계속할까요?', '로그아웃');
    } catch { confirmed = false; }
    if (!confirmed || disposed) return;
    const left = await run('leave', 'leave', () => invoke<DeviceSyncStatus>('device_sync_disconnect'), (next) => {
      adopt(next);
      show('status', '로그아웃했습니다. 이 기기와 서버의 자료는 그대로 남아 있고, 다시 로그인해 합치면 로그아웃하기 전에 맞춘 상태에서 이어 합칩니다.');
    });
    if (!left) return;
    // The way back in: the same account's login, its 아이디 filled in.
    start = 'login';
    if (leaving) form.account = leaving.name;
    await tick();
    (leaving ? passwordField : accountField)?.focus();
  }
</script>

{#snippet notes(place: Place)}
  {#if error && errorAt === place}<p class="archive-error" role="alert">{error}</p>{/if}
  {#if feedback && feedbackAt === place}<p class="archive-feedback" role="status">{feedback}</p>{/if}
{/snippet}

{#snippet newPasswordRows()}
  <div class="settings-row">
    <span class="row-label"><label for="device-sync-new-password">새 비밀번호</label><span class="row-detail" id="device-sync-new-rule">{MIN_ACCOUNT_PASSWORD}자 이상</span>{@render issue('password')}</span>
    <PasswordField bind:this={newPasswordField} id="device-sync-new-password" label="새 비밀번호" bind:value={change.password} autocomplete="new-password" readonly={busy}
      invalid={Boolean(issues.password)} describedby={issues.password ? 'device-sync-password-issue' : 'device-sync-new-rule'} />
  </div>
  <div class="settings-row">
    <span class="row-label"><label for="device-sync-new-confirm">새 비밀번호 확인</label>{@render issue('confirm')}</span>
    <PasswordField bind:this={newConfirmField} id="device-sync-new-confirm" label="새 비밀번호 확인" bind:value={change.confirm} autocomplete="new-password" readonly={busy}
      invalid={Boolean(issues.confirm)} describedby={issues.confirm ? 'device-sync-confirm-issue' : undefined} />
  </div>
{/snippet}

{#snippet deriveWait()}
  <p class="device-sync-wait" role="status"><span class="device-sync-spinner" aria-hidden="true"></span>비밀번호에서 열쇠를 만드는 중입니다. 몇 초 걸립니다.</p>
{/snippet}

{#snippet issue(path: string)}
  {#if issues[path]}<span class="row-detail error-text" id={`device-sync-${path}-issue`} role="alert">{issues[path]}</span>{/if}
{/snippet}

<div id="device-sync-settings" class="device-sync" aria-busy={loading || busy}>
  {#if !desktop}
    <p class="muted">기기 동기화는 데스크톱 앱에서 설정할 수 있습니다.</p>
  {:else if loading}
    <p class="loading" role="status">기기 동기화 상태를 불러오는 중입니다…</p>
  {:else if loadError}
    <p class="archive-error" role="alert">{loadError}<button class="text-button" onclick={() => void load()}>다시 시도</button></p>
  {:else if status}
    <div class="settings-group" role="group" aria-label="기기 동기화 상태">
      <div class="settings-row">
        <span class="row-label">기기 동기화<Hint label="기기 동기화">{privacyText.off} {privacyText.sent} {privacyText.kept} 켜 두면 앱이 열려 있는 동안 바뀐 내용을 몇 초 안에, 그 밖에는 2분마다 맞춥니다.</Hint>
          {#if status.message}<span class="row-detail" class:error-text={alert} id="device-sync-message">{status.message}</span>{/if}
          {#if summary}<span class="row-detail" id="device-sync-summary">{summary}</span>{/if}
          {#if account?.disconnected}<span class="row-detail error-text" id="device-sync-cut">{cutText(status, now, clock.format)}</span>{/if}
          {#if !status.paired}<span class="row-detail">꺼져 있습니다. 로그인한 뒤 합치기를 누르면 켜집니다.</span>{/if}</span>
        <span class="device-sync-state" data-tone={stateTone(status)} id="device-sync-state">{stateLabel(status)}</span>
      </div>
      {#if account}
        <div class="settings-row">
          <span class="row-label">Rhythm 계정<span class="row-detail" id="device-sync-account">아이디 {account.name} · 이 기기의 이름 {status.device_name ?? '—'}</span></span>
          <span class="device-sync-origin">{status.origin}</span>
        </div>
        {#if work}
          <div class="settings-row">
            <span class="row-label">서버 작업<Hint label="서버 작업">서버가 이 계정을 위해 하는 일 가운데 서버에 맡긴 비밀이 필요한 것은 계정 열쇠가 있어야 돌아갑니다. 서버는 열쇠를 메모리에만 두어 다시 시작하면 잊고, 로그인한 기기가 동기화할 때 다시 보냅니다. 열쇠가 없는 동안에도 동기화는 이어집니다.</Hint>
              <span class="row-detail" class:error-text={work.tone === 'alert'} id="device-sync-work-detail">{work.detail}</span></span>
            <span class="device-sync-state" data-tone={work.tone} id="device-sync-work">{work.label}</span>
          </div>
        {/if}
      {:else if status.paired}
        <div class="settings-row">
          <span class="row-label">서버<span class="row-detail">이 기기의 이름 {status.device_name ?? '—'}</span></span>
          <span class="device-sync-origin">{status.origin}</span>
        </div>
      {/if}
      {#if status.local_backup}
        <div class="settings-row">
          <span class="row-label">로컬 백업<Hint label="로컬 백업">기기 동기화가 이 기기의 자료를 바꾸기 전에 만든 백업입니다. 가장 최근 3개를 둡니다. 설정 › 데이터 및 정보의 복원에서 이 파일을 고르면 그때로 돌아갑니다.<code class="popover-code">{status.local_backup.path}</code></Hint>
            <span class="row-detail" id="device-sync-backup">{when(status.local_backup.created_at)} · {status.local_backup.name}</span></span>
        </div>
      {/if}
      {#if status.clock_skew_minutes !== null}
        <div class="settings-row">
          <span class="row-label">시계<span class="row-detail error-text" id="device-sync-clock">이 기기의 시계가 서버와 {Math.abs(status.clock_skew_minutes).toLocaleString('ko-KR')}분 다릅니다. 오늘 화면과 알림은 이 기기의 시계를 따르니 시계를 맞춰 주세요.</span></span>
        </div>
      {/if}
    </div>
    {#if status.state === 'on' || status.state === 'paused'}
      <div class="group-footer">
        <button bind:this={pauseButton} class="button secondary small" onclick={() => void togglePause()}>{status.state === 'paused' ? '다시 켜기' : '일시 중지'}</button>
        {#if status.state === 'on'}<button bind:this={nowButton} class="button small" onclick={() => void syncNow()}>{running === 'now' ? '맞추는 중…' : '지금 동기화'}</button>{/if}
        <button class="button secondary small" id="device-sync-check" aria-describedby={checked ? 'device-sync-check-result' : undefined} onclick={() => void checkServer()}>{running === 'check' ? '확인하는 중…' : '서버와 같은지 확인'}</button>
      </div>
      {#if checked}
        <div class="settings-group" role="group" aria-label="서버와 비교">
          <div class="settings-row">
            <span class="row-label">서버와 비교<span class="row-detail" class:error-text={checked.result === 'different'} id="device-sync-check-result" role="status">{checkText(checked, status.state === 'paused')}</span></span>
            {#if checked.result === 'different'}<button bind:this={matchButton} class="button small" aria-describedby="device-sync-check-result" onclick={openMatch}>이 기기를 서버에 맞추기</button>{/if}
          </div>
        </div>
      {/if}
      {@render notes('check')}
    {/if}
    {#if status.state === 'choose' || status.state === 'stopped'}
      <div class="settings-group-title"><h3 id="device-sync-choose-title">{status.state === 'choose' ? '고르기' : '서버에 맞추기'}</h3></div>
      <div class="settings-group" role="group" aria-labelledby="device-sync-choose-title">
        <div class="settings-row">
          <span class="row-label">{status.state === 'choose' ? '기기 동기화를 이어 갈 방법' : '이 기기를 서버에 맞추기'}
            <span class="row-detail" id="device-sync-choose-detail">{#if status.state === 'stopped'}이 기기의 동기화하는 자료를 서버에 있는 것으로 바꿉니다. 바꾸기 전에 이 기기를 로컬 백업합니다.{:else if status.choose_reason === 'server_restored' || status.choose_reason === 'rejoined'}이 기기를 서버에 맞추거나 이 기기의 자료를 서버에 올립니다. 고르기 전에 무엇이 바뀌고 무엇이 남는지 보여 줍니다.{:else}이 기기를 서버에 맞추거나 복원한 자료를 서버에 올립니다. 고르기 전에 무엇이 바뀌고 무엇이 남는지 보여 줍니다.{/if}</span></span>
          <button bind:this={chooseButton} id="device-sync-choose" class="button small" aria-describedby="device-sync-choose-detail" onclick={openChoice}>{status.state === 'choose' ? '고르기' : '서버에 맞추기'}</button>
        </div>
      </div>
    {:else if status.state === 'upgrade' && onupdate}
      <div class="group-footer"><button class="button secondary small" onclick={onupdate}>업데이트 보기</button></div>
    {/if}
    {@render notes('status')}

    {#if status.state === 'off'}
      <div class="settings-group-title"><h3 id="device-sync-scope-title">보내는 것과 보내지 않는 것</h3></div>
      <div class="settings-group" role="group" aria-labelledby="device-sync-scope-title">
        <div class="settings-row stacked device-sync-scope">
          <p>{privacyText.off}</p>
          <p>{privacyText.sent}</p>
          <p>{privacyText.kept}</p>
        </div>
      </div>
    {/if}

    {#if !status.paired && status.state === 'off'}
      <div class="settings-group-title"><h3 id="device-sync-account-title">{start === 'redeem' ? '초대 코드로 시작' : 'Rhythm 계정 로그인'}</h3><Hint label="Rhythm 계정">Rhythm 계정은 서버 운영자가 만들어 줍니다. 처음에는 운영자에게 받은 초대 코드로 비밀번호를 정하고, 다른 기기에서는 같은 아이디와 비밀번호로 로그인합니다. 비밀번호는 이 기기를 떠나지 않고, 서버에는 비밀번호에서 만든 확인 값만 갑니다. 동기화 토큰과 계정 열쇠는 운영체제 보안 저장소에만 두고, 로그인해도 합치기를 누르기 전에는 자료를 보내지 않습니다.</Hint></div>
      {#if !status.token_storage}<p class="archive-error" role="alert" id="device-sync-no-store">{isLinux && storeReason ? storeReason : '이 기기에는 동기화 토큰을 둘 운영체제 보안 저장소가 없어 기기 동기화를 쓸 수 없습니다.'}</p>{/if}
      <form id="device-sync-account-form" class="settings-group" aria-labelledby="device-sync-account-title" novalidate onsubmit={start === 'redeem' ? redeem : login}>
        <div class="settings-row">
          <span class="row-label"><label for="device-sync-account-name">아이디</label>{@render issue('account')}</span>
          <input bind:this={accountField} id="device-sync-account-name" class="device-sync-text" type="text" bind:value={form.account} placeholder="운영자가 알려 준 아이디" maxlength="64" autocomplete="username" spellcheck="false" autocapitalize="off"
            readonly={busy} disabled={!status.token_storage} aria-invalid={Boolean(issues.account)} aria-describedby={issues.account ? 'device-sync-account-issue' : undefined} />
        </div>
        {#if start === 'redeem'}
          <div class="settings-row">
            <span class="row-label"><label for="device-sync-invite">초대 코드</label>{@render issue('code')}</span>
            <input bind:this={inviteField} id="device-sync-invite" class="device-sync-text device-sync-code-field" type="text" bind:value={form.invite} placeholder="ABCDE-FGHJK" maxlength="20" autocomplete="off" spellcheck="false" autocapitalize="characters"
              readonly={busy} disabled={!status.token_storage} aria-invalid={Boolean(issues.code)} aria-describedby={issues.code ? 'device-sync-code-issue' : undefined} />
          </div>
          <div class="settings-row">
            <span class="row-label"><label for="device-sync-password">새 비밀번호</label><span class="row-detail" id="device-sync-password-rule">{MIN_ACCOUNT_PASSWORD}자 이상</span>{@render issue('password')}</span>
            <PasswordField bind:this={passwordField} id="device-sync-password" label="새 비밀번호" bind:value={form.password} autocomplete="new-password" readonly={busy} disabled={!status.token_storage}
              invalid={Boolean(issues.password)} describedby={issues.password ? 'device-sync-password-issue' : 'device-sync-password-rule'} />
          </div>
          <div class="settings-row">
            <span class="row-label"><label for="device-sync-confirm">새 비밀번호 확인</label>{@render issue('confirm')}</span>
            <PasswordField bind:this={confirmField} id="device-sync-confirm" label="새 비밀번호 확인" bind:value={form.confirm} autocomplete="new-password" readonly={busy} disabled={!status.token_storage}
              invalid={Boolean(issues.confirm)} describedby={issues.confirm ? 'device-sync-confirm-issue' : undefined} />
          </div>
        {:else}
          <div class="settings-row">
            <span class="row-label"><label for="device-sync-password">비밀번호</label>{@render issue('password')}</span>
            <PasswordField bind:this={passwordField} id="device-sync-password" label="비밀번호" bind:value={form.password} autocomplete="current-password" readonly={busy} disabled={!status.token_storage}
              invalid={Boolean(issues.password)} describedby={issues.password ? 'device-sync-password-issue' : undefined} />
          </div>
        {/if}
        <div class="settings-row">
          <span class="row-label"><label for="device-sync-account-device">기기 이름</label>{@render issue('name')}</span>
          <input bind:this={accountNameField} id="device-sync-account-device" class="device-sync-text" type="text" bind:value={form.name} placeholder="예: 연구실 노트북" maxlength="64" autocomplete="off" spellcheck="false"
            readonly={busy} disabled={!status.token_storage} aria-invalid={Boolean(issues.name)} aria-describedby={issues.name ? 'device-sync-name-issue' : undefined} />
        </div>
        {#if start === 'redeem'}
          <div class="settings-row stacked device-sync-scope" id="device-sync-redeem-note">
            <p>비밀번호는 이 기기를 떠나지 않아 운영자도 알 수 없습니다. 잊으면 운영자에게 재설정 초대 코드를 받아야 하고, 로그인된 기기가 하나도 없을 때 받으면 서버에 맡긴 사이버캠퍼스 로그인을 다시 넣어야 합니다.</p>
            <p class="device-sync-warning">비밀번호를 잊어 받은 재설정 초대 코드라면, 이 계정에 로그인된 기기가 있을 때는 그 기기의 설정 › 기기 동기화 › 계정에서 넣어 주세요. 여기에서 넣으면 계정 열쇠가 새로 만들어져 서버에 맡긴 사이버캠퍼스 로그인이 지워지고, 다른 기기는 모두 로그아웃됩니다.</p>
          </div>
        {/if}
      </form>
      <div class="group-footer">
        <button class="text-button" type="button" aria-controls="device-sync-account-form" disabled={!status.token_storage} onclick={() => void switchStart()}>{start === 'redeem' ? '아이디와 비밀번호로 로그인' : '초대 코드로 시작'}</button>
        <button class="button small" type="submit" form="device-sync-account-form" disabled={!status.token_storage} aria-disabled={busy}>{running === 'login' ? '로그인하는 중…' : running === 'redeem' ? '시작하는 중…' : start === 'redeem' ? '초대 코드로 시작' : '로그인'}</button>
      </div>
      {#if deriving}{@render deriveWait()}{/if}
      {@render notes('account')}
    {/if}

    {#if status.paired && status.state === 'off'}
      <div class="settings-group-title"><h3 id="device-sync-merge-title">합치기</h3></div>
      <div class="settings-group" role="group" aria-labelledby="device-sync-merge-title">
        <div class="settings-row">
          <span class="row-label">이 기기의 자료와 서버의 자료 합치기<span class="row-detail" id="device-sync-merge-detail">서버가 비어 있으면 이 기기의 자료를 모두 올립니다. 같은 항목이 양쪽에서 다르면 서버의 값이 남고 이 기기의 값은 충돌 목록에 남아 되돌릴 수 있습니다. 공지의 읽음과 저장은 양쪽 것을 모두 남깁니다.</span></span>
          <button bind:this={mergeButton} class="button small" aria-describedby="device-sync-merge-detail" onclick={() => void merge()}>{running === 'preview' ? '미리 보는 중…' : running === 'merge' ? '합치는 중…' : '합치기'}</button>
        </div>
        {#if preview}
          <div class="settings-row stacked" id="device-sync-preview">
            <span class="row-label">합치기 미리 보기<span class="row-detail">서버 {preview.server_records.toLocaleString('ko-KR')}개 · 이 기기 {preview.local_records.toLocaleString('ko-KR')}개. {previewText(preview)}</span></span>
            {#if preview.kinds.length}
              <ul class="device-sync-kinds" aria-label="항목별 미리 보기">
                {#each preview.kinds as kind (kind.kind)}<li><span>{kind.label}</span><span class="row-detail">{previewKindText(kind)}</span></li>{/each}
              </ul>
            {/if}
          </div>
        {/if}
        <div class="settings-row">
          <span class="row-label">서버 자료로 시작<span class="row-detail" id="device-sync-start-detail">합치지 않고 이 기기의 동기화하는 자료를 서버에 있는 것으로 바꿉니다. 바꾸기 전에 이 기기를 로컬 백업합니다.</span></span>
          <button class="button secondary small" aria-describedby="device-sync-start-detail" onclick={() => void startFromServer()}>{running === 'start-preview' ? '미리 보는 중…' : running === 'start' ? '받는 중…' : '서버 자료로 시작'}</button>
        </div>
      </div>
      {@render notes('merge')}
    {/if}

    {#if joined}
      <div class="settings-group-title"><h3 id="device-sync-conflicts-title" tabindex="-1" bind:this={conflictsTitle}>충돌</h3><Hint label="충돌">같은 항목을 두 기기에서 다르게 바꾸면 서버에 먼저 올라간 값이 남고, 이 기기의 값은 여기에 남습니다. 내 값으로 되돌리면 이 기기의 새 변경이 되어 다음 동기화 때 올라갑니다. 다른 기기에서 지운 항목은 되살리지 않습니다. 기록은 30일 동안 두고, 200건을 넘으면 이미 되돌린 기록만 지웁니다.</Hint></div>
      {#if conflictsError}
        <p class="archive-error" role="alert">{conflictsError}<button class="text-button" onclick={() => void readConflicts()}>다시 시도</button></p>
      {:else if conflicts === null}
        <p class="loading" role="status">충돌 목록을 불러오는 중입니다…</p>
      {:else if !conflicts.length}
        <p class="muted group-empty" id="device-sync-no-conflicts">충돌이 없습니다.</p>
      {:else}
        <ul class="settings-group" aria-labelledby="device-sync-conflicts-title" id="device-sync-conflicts">
          {#each shownConflicts as entry (entry.id)}
            <li class="settings-row">
              <span class="row-label">{entry.label}{#if entry.title}{' · '}{entry.title}{/if}
                <span class="row-detail" id={`device-sync-conflict-${entry.id}`}>{conflictText(entry, clock.format)}</span>
                <span class="row-detail">{when(entry.at)}{#if entry.reverted_at}{' · '}내 값으로 되돌림{:else if entry.field !== null && !entry.revertible}{' · '}되돌릴 수 없습니다{/if}</span></span>
              {#if entry.revertible}<button class="button secondary small" aria-describedby={`device-sync-conflict-${entry.id}`} onclick={() => void revert(entry)}>내 값으로 되돌리기</button>{/if}
            </li>
          {/each}
        </ul>
        {#if conflicts.length > CONFLICT_PREVIEW}<div class="group-footer"><button class="text-button" aria-expanded={allConflicts} aria-controls="device-sync-conflicts" onclick={() => allConflicts = !allConflicts}>{allConflicts ? '처음 10건만 보기' : moreConflicts ? `최근 ${conflicts.length.toLocaleString('ko-KR')}건 보기` : `${conflicts.length.toLocaleString('ko-KR')}건 모두 보기`}</button>{#if allConflicts && moreConflicts}<button class="text-button" aria-controls="device-sync-conflicts" disabled={busy} onclick={() => void moreConflictsPlease()}>이전 기록 더 불러오기</button>{/if}</div>{/if}
      {/if}
      {@render notes('conflicts')}

      {#if status.state !== 'revoked'}
        <div class="settings-group-title"><h3 id="device-sync-devices-title">기기</h3><Hint label="기기">이 계정에 로그인한 기기입니다. 목록은 누를 때만 서버에서 받아 옵니다. 다른 기기의 연결을 끊으면 그 기기는 더 이상 동기화하지 못하고, 다시 쓰려면 다시 로그인해야 합니다. 그 기기의 자료는 지우지 않습니다.</Hint></div>
        {#if devices}
          <ul class="settings-group" aria-labelledby="device-sync-devices-title" id="device-sync-devices">
            {#each devices as device (device.id)}
              <li class="settings-row">
                <span class="row-label">{device.name}{#if device.current}<span class="device-sync-tag">이 기기</span>{/if}
                  <span class="row-detail">{device.revoked_at ? `연결 끊김 · ${when(device.revoked_at)}` : `마지막 접속 ${when(device.last_seen_at)}`}{' · '}로그인한 날 {archiveDate(device.paired_at)}</span></span>
                {#if !device.current && !device.revoked_at}<button class="button secondary small danger" aria-label={`${device.name} 연결 끊기`} onclick={() => void revokeDevice(device)}>연결 끊기</button>{/if}
              </li>
            {/each}
          </ul>
          <div class="group-footer"><button class="text-button" onclick={() => void loadDevices()}>{running === 'devices' ? '불러오는 중…' : '기기 목록 다시 불러오기'}</button></div>
        {:else}
          <div class="settings-group">
            <div class="settings-row">
              <span class="row-label">로그인한 기기<span class="row-detail">누르면 서버에서 기기 목록을 받아 옵니다.</span></span>
              <button class="button secondary small" onclick={() => void loadDevices()}>{running === 'devices' ? '불러오는 중…' : '기기 목록 보기'}</button>
            </div>
          </div>
        {/if}
        {#if account}
          <div class="settings-group device-sync-new" role="group" aria-label="새 기기 연결">
            <div class="settings-row">
              <span class="row-label">새 기기 연결<span class="row-detail" id="device-sync-new-login">다른 기기에서 설정 › 기기 동기화를 열고 아이디 {account.name}와 비밀번호로 로그인합니다.</span></span>
            </div>
          </div>
        {/if}
        {@render notes('devices')}
      {/if}
    {/if}

    {#if account && status.state !== 'revoked'}
      <div class="settings-group-title"><h3 id="device-sync-keys-title">계정</h3><Hint label="계정">비밀번호는 이 기기를 떠나지 않아 운영자도 알 수 없습니다. 계정 열쇠는 이 계정에 로그인한 모든 기기가 같은 것을 갖고, 서버에 맡긴 비밀(사이버캠퍼스 로그인 같은)을 잠급니다. 비밀번호를 바꾸거나 이 기기에서 재설정 초대를 받아도 열쇠는 그대로입니다.</Hint></div>
      <div class="settings-group" role="group" aria-labelledby="device-sync-keys-title">
        <div class="settings-row">
          <span class="row-label">비밀번호 바꾸기<span class="row-detail" id="device-sync-change-detail">지금 비밀번호와 새 비밀번호를 넣습니다. 다른 기기는 로그인한 채로 남습니다.</span></span>
          <button bind:this={passwordButton} class="button secondary small" aria-expanded={passwordForm === 'change'} aria-controls="device-sync-change-form" aria-describedby="device-sync-change-detail" onclick={() => void openPasswordForm('change')}>비밀번호 바꾸기</button>
        </div>
        {#if passwordForm === 'change'}
          <form id="device-sync-change-form" class="device-sync-subform" aria-label="비밀번호 바꾸기" novalidate onsubmit={changePassword} {@attach escapeCloses}>
            <div class="settings-row">
              <span class="row-label"><label for="device-sync-current">지금 비밀번호</label>{@render issue('current')}</span>
              <PasswordField bind:this={currentField} id="device-sync-current" label="지금 비밀번호" bind:value={change.current} autocomplete="current-password" readonly={busy}
                invalid={Boolean(issues.current)} describedby={issues.current ? 'device-sync-current-issue' : undefined} />
            </div>
            {@render newPasswordRows()}
            <div class="settings-row device-sync-subform-actions">
              <button class="text-button" type="button" onclick={() => void closePasswordForm()}>취소</button>
              <button class="button small" type="submit" aria-disabled={busy}>{running === 'password' ? '바꾸는 중…' : '바꾸기'}</button>
            </div>
          </form>
        {/if}
        <div class="settings-row">
          <span class="row-label">비밀번호를 잊었을 때<span class="row-detail" id="device-sync-reset-detail">운영자에게 재설정 초대 코드를 받아 이 기기에서 새 비밀번호를 정합니다. 이 기기가 로그인해 있으니 계정 열쇠와 서버에 맡긴 것, 다른 기기의 로그인이 그대로 남습니다.</span></span>
          <button bind:this={resetButton} class="button secondary small" aria-expanded={passwordForm === 'reset'} aria-controls="device-sync-reset-form" aria-describedby="device-sync-reset-detail" onclick={() => void openPasswordForm('reset')}>재설정 초대 코드 넣기</button>
        </div>
        {#if passwordForm === 'reset'}
          <form id="device-sync-reset-form" class="device-sync-subform" aria-label="재설정 초대 코드 넣기" novalidate onsubmit={resetPassword} {@attach escapeCloses}>
            <div class="settings-row">
              <span class="row-label"><label for="device-sync-reset-code">초대 코드</label>{@render issue('code')}</span>
              <input bind:this={resetCodeField} id="device-sync-reset-code" class="device-sync-text device-sync-code-field" type="text" bind:value={change.code} placeholder="ABCDE-FGHJK" maxlength="20" autocomplete="off" spellcheck="false" autocapitalize="characters"
                readonly={busy} aria-invalid={Boolean(issues.code)} aria-describedby={issues.code ? 'device-sync-code-issue' : undefined} />
            </div>
            {@render newPasswordRows()}
            <div class="settings-row device-sync-subform-actions">
              <button class="text-button" type="button" onclick={() => void closePasswordForm()}>취소</button>
              <button class="button small" type="submit" aria-disabled={busy}>{running === 'reset' ? '정하는 중…' : '새 비밀번호 정하기'}</button>
            </div>
          </form>
        {/if}
        <div class="settings-row">
          {#if forgets(account)}
            <span class="row-label">서버에서 열쇠 지우기<span class="row-detail" id="device-sync-key-detail">서버가 메모리에 둔 계정 열쇠를 지웁니다. 열쇠가 필요한 서버 작업은 이 계정의 기기에서 열쇠 보내기를 누를 때까지 멈춥니다. 로그인한 다른 기기도 그때까지 열쇠를 보내지 않습니다.</span></span>
          {:else}
            <span class="row-label">열쇠 보내기<span class="row-detail" id="device-sync-key-detail">{account.key_forgotten ? '이 계정의 기기에서 서버의 계정 열쇠를 지워, 아무 기기도 열쇠를 보내지 않습니다.' : '이 기기는 서버에 계정 열쇠를 보내지 않습니다.'} 누르면 지금 보내고, 동기화하는 동안 서버가 열쇠를 잃으면 다시 보냅니다.</span></span>
          {/if}
          <button bind:this={keyButton} id="device-sync-key" class="button secondary small" class:danger={forgets(account)} aria-describedby="device-sync-key-detail" onclick={() => void toggleKey()}>{running === 'forget' ? '지우는 중…' : running === 'supply' ? '보내는 중…' : forgets(account) ? '서버에서 열쇠 지우기' : '열쇠 보내기'}</button>
        </div>
      </div>
      {#if deriving}{@render deriveWait()}{/if}
      {@render notes('keys')}
    {/if}

    {#if status.paired}
      <div class="settings-group-title"><h3 id="device-sync-leave-title">로그아웃</h3></div>
      <div class="settings-group" role="group" aria-labelledby="device-sync-leave-title">
        <div class="settings-row">
          <span class="row-label">이 기기에서 로그아웃<span class="row-detail" id="device-sync-leave-detail">서버에 이 기기의 로그인을 끊도록 알리고 동기화 토큰과 계정 열쇠를 이 기기에서 지웁니다. 서버에 닿지 않아도 이 기기에서는 로그아웃합니다. 이 기기와 서버의 자료는 그대로 남고, 다시 로그인할 수 있습니다.</span></span>
          <button class="button secondary small danger" aria-describedby="device-sync-leave-detail" onclick={() => void disconnect()}>{running === 'leave' ? '로그아웃하는 중…' : '로그아웃'}</button>
        </div>
      </div>
      {@render notes('leave')}
    {/if}
  {/if}
</div>

{#if choosing && status}<DeviceSyncChoice {status} checked={fromCheck} onclose={(outcome) => void choiceClosed(outcome)} />{/if}

<style>
  .device-sync-state { flex-shrink: 0; font-size: 12px; font-weight: 600; color: var(--secondary); padding: 2px 9px; border: 1px solid var(--line-strong); border-radius: 13px; white-space: nowrap; }
  .device-sync-state[data-tone='on'] { color: var(--accent); border-color: var(--accent); background: var(--soft); }
  .device-sync-state[data-tone='wait'] { color: var(--text-2); }
  .device-sync-state[data-tone='alert'] { color: var(--danger); border-color: currentColor; }
  .device-sync-origin { min-width: 0; font-family: ui-monospace, SFMono-Regular, Consolas, monospace; font-size: 12px; color: var(--text-2); overflow-wrap: anywhere; text-align: right; user-select: text; }
  .device-sync-text { width: min(300px, 100%); flex-shrink: 1; }
  .device-sync-code-field { font-family: ui-monospace, SFMono-Regular, Consolas, monospace; letter-spacing: .04em; text-transform: uppercase; }
  .device-sync-code-field::placeholder { text-transform: none; }
  .device-sync-scope p { margin: 0; font-size: 13px; line-height: 1.6; color: var(--text); word-break: keep-all; }
  .device-sync-tag { margin-left: 6px; padding: 0 7px; font-size: 11px; font-weight: 600; color: var(--accent); background: var(--soft); border-radius: 10px; }
  .device-sync-new { margin-top: 12px; }
  .device-sync-kinds { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; font-size: 13px; }
  .device-sync-kinds li { display: flex; flex-wrap: wrap; gap: 0 10px; align-items: baseline; }
  .device-sync-kinds .row-detail { flex-basis: auto; margin-top: 0; }
  .group-footer + .settings-group-title, .archive-feedback + .settings-group-title, .archive-error + .settings-group-title { margin-top: 18px; }
  /* Rhythm 계정 (task C34): the open password form sits inside its group under its row, the warning of a
     reset invitation stands out from the note above it, and the wait for Argon2id is one quiet line. */
  .device-sync-subform { border-top: 1px solid var(--line); background: var(--sidebar); }
  .device-sync-subform + .settings-row { border-top: 1px solid var(--line); }
  .device-sync-subform:last-child { border-radius: 0 0 10px 10px; }
  .device-sync-subform-actions { justify-content: flex-end; gap: 14px; }
  .device-sync-warning { font-weight: 600; }
  .device-sync-wait { display: flex; align-items: center; gap: 8px; margin: 10px 4px 0; font-size: 12px; color: var(--secondary); }
  .device-sync-spinner { width: 12px; height: 12px; flex-shrink: 0; border: 2px solid var(--line-strong); border-top-color: var(--accent); border-radius: 50%; animation: device-sync-spin .9s linear infinite; }
  @keyframes device-sync-spin { to { transform: rotate(360deg); } }
  @media (max-width: 640px) {
    .device-sync-text { flex: 1 1 100%; width: auto; }
    .device-sync-origin { flex: 1 1 100%; text-align: left; }
  }
  /* The phone (PHASE6-PLAN §2.1–2.2): the pane is a page of its own (App); its fields and buttons are
     at least 44 px, a row's button goes under its words, and the words are two steps up. */
  :global(:root[data-form=phone]) .device-sync :is(.button, .text-button) { min-height: 44px; }
  :global(:root[data-form=phone]) .device-sync .settings-row:has(> .button) > .row-label { flex-basis: 100%; }
  :global(:root[data-form=phone]) .device-sync-wait { font-size: 14px; }
  :global(:root[data-form=phone]) .device-sync .group-footer { flex-wrap: wrap; gap: 8px; }
  :global(:root[data-form=phone]) .device-sync-text { min-height: 44px; font-size: 16px; }
  :global(:root[data-form=phone]) .device-sync-state { padding: 4px 11px; font-size: 13px; }
  :global(:root[data-form=phone]) .device-sync-origin { font-size: 14px; }
  :global(:root[data-form=phone]) .device-sync-scope p, :global(:root[data-form=phone]) .device-sync-kinds { font-size: 15px; }
  :global(:root[data-form=phone]) .device-sync-tag { font-size: 12px; }
</style>
