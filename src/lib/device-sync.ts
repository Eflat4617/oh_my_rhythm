import type { ClockFormat, DeviceSyncAccount, DeviceSyncCheck, DeviceSyncConflict, DeviceSyncError, DeviceSyncPreview, DeviceSyncStatus } from './types';
import { archiveDate, archiveError } from './archive-format';

// Words of 설정 › 기기 동기화 (PHASE5-PLAN §2.7, §2.9; DECISIONS D55). The
// device sync commands reject with `{ code, message, issues }` whose message
// is already Korean (src-tauri/src/device_sync/commands.rs); a failure before
// them (the IPC bridge) can still arrive as a plain string.

/** What device sync sends, as one list of words (PHASE5-PLAN §2.9). */
export const syncedData = '계획·할 일·노트·공지 상태(읽음·저장·관심 표시·휴지통)·직접 넣은 관심사·사이버캠퍼스 과제 목록·열람실 설정·앱 설정';

/**
 * What stays on this device and what leaves it once sync is on (PHASE5-PLAN §2.9, with a Rhythm 계정's
 * server: DECISIONS U48, the only way a device syncs). Every screen that says where personal data lives
 * uses these sentences (README.md says the same). The server is the account's (its operator's); the
 * 사이버캠퍼스 login goes to it only when the person hands it over, sealed with the account's key
 * (PHASE8-PLAN §2.2), and a pressed AI task's text passes it when the server or another device runs it
 * (§2.5, C35).
 */
export const privacyText = {
  off: '기기 동기화를 켜지 않으면 개인 자료는 이 기기에만 있습니다.',
  sent: `켜면 ${syncedData}이 로그인한 Rhythm 계정의 서버로 갑니다.`,
  kept: '비밀번호·API 키·공지 본문과 첨부·알림 기록은 보내지 않습니다. 사이버캠퍼스 로그인은 설정 › 사이버캠퍼스에서 서버에 맡길 때만 이 계정의 열쇠로 잠가 보내고, 그 뒤로는 서버가 강의 공지와 첨부를 가져와 이 계정의 기기로 보냅니다. AI 도우미로 누른 작업은 동의한 뒤에만 보내고, 계정 서버가 실행하거나 ChatGPT가 연결된 다른 기기에 맡길 때는 그 글이 이 계정의 서버를 거칩니다.',
} as const;

/** The rejection of a device sync command, or null for a failure outside them. */
export function deviceSyncFailure(reason: unknown): DeviceSyncError | null {
  if (typeof reason !== 'object' || reason === null) return null;
  const { code, message, issues } = reason as Partial<DeviceSyncError>;
  return typeof code === 'string' && typeof message === 'string' ? { code, message, issues: Array.isArray(issues) ? issues : [] } : null;
}

/** The Korean message to show for a failed device sync command. */
export function deviceSyncError(reason: unknown): string {
  const failure = deviceSyncFailure(reason);
  if (failure) return /[가-힣]/.test(failure.message) ? failure.message : '작업을 완료하지 못했습니다. 다시 시도해 주세요.';
  return archiveError(reason);
}

/** Whether an event's payload is a status, as `device-sync://status` sends it. */
export function isDeviceSyncStatus(value: unknown): value is DeviceSyncStatus {
  if (typeof value !== 'object' || value === null) return false;
  const { state, paired, pending, conflicts } = value as Partial<DeviceSyncStatus>;
  return typeof state === 'string' && typeof paired === 'boolean' && Number.isInteger(pending) && Number.isInteger(conflicts);
}

/** How old the last round may be when the phone app comes forward before that runs one (PHASE6-PLAN §2.11). */
export const RESUME_ROUND_MS = 2 * 60_000;

/**
 * Whether the phone app coming forward runs a round: sync is on, none is running, and the last one
 * (tried, whatever came of it) is over two minutes old or there was none. Paused, off and every state
 * that waits for the person run nothing.
 */
export function roundDueOnResume(status: DeviceSyncStatus, now: number): boolean {
  if (status.state !== 'on' || status.syncing) return false;
  const last = status.last_attempt_at === null ? Number.NaN : Date.parse(status.last_attempt_at);
  return Number.isNaN(last) || now - last > RESUME_ROUND_MS;
}

/**
 * The phone app (PHASE6-PLAN §2.11): Android freezes or ends an app in the background, so the sync
 * loop's own two-minute round may not have run. When the app comes forward (the page turns visible)
 * and roundDueOnResume says so, one round runs as 지금 동기화 runs it; reading the status is local, so
 * nothing reaches the server while sync is off (I1). The returned function stops following.
 */
export function syncOnResume(call: <T>(command: string) => Promise<T>): () => void {
  let asking = false;
  const resumed = async () => {
    if (document.visibilityState !== 'visible' || asking) return;
    asking = true;
    try {
      const status = await call<DeviceSyncStatus>('device_sync_status');
      if (isDeviceSyncStatus(status) && roundDueOnResume(status, Date.now())) await call<DeviceSyncStatus>('device_sync_now');
    } catch {
      // The loop's own round follows; the settings pane and the sidebar line say how rounds go.
    } finally {
      asking = false;
    }
  };
  document.addEventListener('visibilitychange', resumed);
  return () => document.removeEventListener('visibilitychange', resumed);
}

/**
 * What a `device-sync://changed` payload asks the person to look at: the plans
 * whose blocks ahead gave way to another device's (다시 맞추기 필요) and whether
 * terms overlap now. Anything malformed reads as nothing.
 */
export function syncedChanges(value: unknown): { replan: string[]; overlappingTerms: boolean } {
  if (typeof value !== 'object' || value === null) return { replan: [], overlappingTerms: false };
  const { replan, overlapping_terms: terms } = value as { replan?: unknown; overlapping_terms?: unknown };
  return {
    replan: Array.isArray(replan) ? replan.filter((id): id is string => typeof id === 'string') : [],
    overlappingTerms: Array.isArray(terms) && terms.length > 0,
  };
}

// ---- Rhythm 계정 (PHASE8-PLAN §2.3, §2.8; task C34 over task B34's commands) ----

/**
 * The shortest new password the screen takes. The server never sees a password, only what the device
 * derives from it, so it has no rule of its own; the backend refuses fewer than 8 characters
 * (device_sync/commands/account.rs) and the screen asks for 10.
 */
export const MIN_ACCOUNT_PASSWORD = 10;

/**
 * login_failed: the server gives one answer for a wrong name or password, an account no invitation
 * started yet and one its operator turned off (docs/SYNC.md, "The same answer"); a lock has its own.
 */
export const loginFailedText = '아이디나 비밀번호가 맞지 않습니다. 아직 초대 코드로 시작하지 않았거나 운영자가 꺼 둔 계정일 수도 있습니다.';

/** The Korean message of a failed account command: the backend's, with login_failed's one answer. */
export function accountError(reason: unknown): string {
  return deviceSyncFailure(reason)?.code === 'login_failed' ? loginFailedText : deviceSyncError(reason);
}

/** Why a new password (typed twice) cannot be set, by field (`password`, `confirm`); empty when it can. */
export function newPasswordIssues(password: string, confirm: string): Record<string, string> {
  if (!password) return { password: '새 비밀번호를 입력해 주세요.' };
  // Counted as the backend counts it, composed (NFC): decomposed jamo do not make a password longer.
  if ([...password.normalize('NFC')].length < MIN_ACCOUNT_PASSWORD) return { password: `새 비밀번호는 ${MIN_ACCOUNT_PASSWORD}자 이상으로 정해 주세요.` };
  if (!confirm) return { confirm: '새 비밀번호를 한 번 더 입력해 주세요.' };
  return confirm === password ? {} : { confirm: '두 번 입력한 새 비밀번호가 다릅니다. 같은 비밀번호를 다시 입력해 주세요.' };
}

/** How long ago a time was: minutes, then hours, then (past a day) its date and time in the clock format. */
export function agoText(at: string, now: number, format: ClockFormat): string {
  const minutes = Math.max(0, Math.floor((now - Date.parse(at)) / 60_000));
  if (minutes < 1) return '방금';
  if (minutes < 60) return `${minutes}분 전`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)}시간 전`;
  return archiveDate(at, format);
}

/** An account's sync on and nothing through for over five minutes (`account.disconnected`), in one line. */
export function cutText(status: DeviceSyncStatus, now: number, format: ClockFormat): string {
  const last = status.last_success_at;
  return `동기화가 끊겼습니다 · ${last ? `마지막 동기화 ${agoText(last, now, format)}` : '아직 서버와 맞추지 못했습니다'}`;
}

/**
 * 서버 작업 (PHASE8-PLAN §2.8): whether the account's core on the server holds the account key, as this
 * device last looked, or why it cannot say. Null before any look since the app opened, and for a device
 * not logged in.
 */
export function serverWork(status: DeviceSyncStatus): { label: string; detail: string; tone: 'on' | 'wait' | 'alert' } | null {
  const account = status.account;
  if (!account || status.state === 'revoked') return null;
  if (account.key_refused) return { label: '열쇠가 맞지 않음', detail: '이 기기의 계정 열쇠가 서버의 것과 다릅니다. 다른 기기에서 계정 열쇠가 새로 만들어졌다면 로그아웃한 뒤 다시 로그인해 주세요.', tone: 'alert' };
  if (status.offline) return { label: '서버에 닿지 않음', detail: '서버에 닿으면 상태를 다시 확인합니다.', tone: 'wait' };
  if (account.server_key === 'held') return { label: '동작 중', detail: '서버가 계정 열쇠를 가지고 있습니다.', tone: 'on' };
  if (account.server_key !== 'needed') return null;
  // A device of the account asked the server to forget the key: nobody sends it until 열쇠 보내기 (K3).
  if (account.key_forgotten) return { label: '열쇠를 지움', detail: '이 계정의 기기에서 서버의 계정 열쇠를 지웠습니다. 어느 기기에서든 열쇠 보내기를 누르면 이어집니다.', tone: 'wait' };
  const detail = !account.supply_key
    ? '이 기기는 열쇠를 보내지 않습니다. 로그인한 다른 기기가 동기화하거나 여기서 열쇠 보내기를 누르면 이어집니다.'
    : status.state === 'on' ? '이 기기가 곧 열쇠를 보냅니다.' : '로그인한 기기가 동기화하면 열쇠를 보내 이어집니다.';
  return { label: '열쇠를 기다리는 중', detail, tone: 'wait' };
}

/** Whether the key button forgets (서버에서 열쇠 지우기) rather than sends (열쇠 보내기): this device sends the key and the account has not asked the server to forget it. */
export function forgets(account: DeviceSyncAccount): boolean {
  return account.supply_key && !account.key_forgotten;
}

/** The state in a word or two (PHASE5-PLAN §2.7's list). */
export function stateLabel(status: DeviceSyncStatus): string {
  switch (status.state) {
    case 'on': return status.syncing ? '동기화 중' : status.offline ? '오프라인' : '켜짐';
    case 'paused': return '일시 중지';
    case 'choose': return '고르기 필요';
    case 'upgrade': return '업데이트 필요';
    case 'revoked': return '폐기됨';
    case 'stopped': return '멈춤';
    default: return '꺼짐';
  }
}

/** How the state should look: running, waiting on the network or a pause, or needing the person. */
export function stateTone(status: DeviceSyncStatus): 'off' | 'on' | 'wait' | 'alert' {
  if (status.state === 'off') return 'off';
  if (status.state === 'paused') return 'wait';
  if (status.state !== 'on') return 'alert';
  if (status.offline) return 'wait';
  return status.problem ? 'alert' : 'on';
}

/** Whether the status speaks of something that needs the person, rather than of a pause or a pairing. */
export function stateNeedsPerson(status: DeviceSyncStatus): boolean {
  return status.problem !== null || ['choose', 'upgrade', 'revoked', 'stopped'].includes(status.state);
}

/**
 * Whether the sidebar shows its one line (PHASE5-PLAN §2.7): a state that waits
 * on the person or a failing round, but not a pause or a device offline, which
 * mend themselves; and a Rhythm 계정's sync cut for over five minutes
 * (PHASE8-PLAN §2.8: the server works for the account, so a device left behind says so).
 */
export function sidebarAlert(status: DeviceSyncStatus): boolean {
  return stateTone(status) === 'alert' || Boolean(status.account?.disconnected);
}

/** The sidebar line's words after 기기 동기화: the state, 확인 필요 while rounds fail, or 끊김 for an account cut off. */
export function attentionLabel(status: DeviceSyncStatus): string {
  if (stateTone(status) !== 'alert' && status.account?.disconnected) return '끊김';
  return status.state === 'on' ? '확인 필요' : stateLabel(status);
}

// ---- The choices (PHASE5-PLAN §2.7, §2.8; task B28's commands) ----

/** 이 기기를 서버에 맞추기, or 복원한 자료를 서버에 올리기 (this device's after the server's restore). */
export type DeviceSyncChoice = 'match' | 'upload';

/** In 고르기 필요: the server went back to a backup (while this device synced, or while it was disconnected). */
function serverWentBack(status: DeviceSyncStatus): boolean {
  return status.choose_reason === 'server_restored' || status.choose_reason === 'rejoined';
}

/** A choice's name, as its button says it. */
export function choiceLabel(choice: DeviceSyncChoice, status: DeviceSyncStatus): string {
  if (choice === 'match') return '이 기기를 서버에 맞추기';
  return serverWentBack(status) ? '이 기기의 자료를 서버에 올리기' : '복원한 자료를 서버에 올리기';
}

/** The choices a state offers: both in 고르기 필요, only 서버에 맞추기 in 멈춤. */
export function choicesFor(status: DeviceSyncStatus): DeviceSyncChoice[] {
  if (status.state === 'choose') return ['match', 'upload'];
  return status.state === 'stopped' ? ['match'] : [];
}

/** Why 서버와 같은지 확인 offers 이 기기를 서버에 맞추기: the two differ though nothing is left to send or pull. */
export const differentReason = '이 기기와 서버의 자료가 다릅니다. 보낼 것과 받을 것을 모두 맞춘 뒤에도 다르니, 이 기기를 서버에 맞추면 같아집니다.';

/** What 서버와 같은지 확인 found, in a sentence or two. */
export function checkText(check: DeviceSyncCheck, paused: boolean): string {
  const records = (value: number) => `${value.toLocaleString('ko-KR')}개`;
  if (check.result === 'same') return `이 기기와 서버의 자료가 같습니다. 동기화하는 항목 ${records(check.local_records)}.`;
  if (check.result === 'different') return `${differentReason} 이 기기 ${records(check.local_records)} · 서버 ${records(check.server_records)}.`;
  const why = check.pending > 0
    ? `아직 서버에 올리지 않은 변경 ${records(check.pending)}가 있어`
    : '서버에 아직 받지 않은 변경이 있어';
  return `${why} 비교하지 않았습니다. ${paused ? '다시 켜서 맞춘 뒤' : '지금 동기화가 끝난 뒤'} 다시 확인해 주세요.`;
}

/** Why rounds wait for a choice, and that nothing moves until one is made. */
export function choiceReason(status: DeviceSyncStatus): string {
  const wait = '고를 때까지 이 기기는 서버에서 받지도, 서버로 올리지도 않습니다.';
  if (status.state === 'stopped' && status.problem) return `${status.problem === 'too_large' ? '올릴 변경 가운데 서버가 받을 수 있는 크기를 넘는 것이 있어' : '서버가 이 기기의 변경을 받지 않아'} 기기 동기화를 멈췄습니다. 이 기기를 서버에 맞추면 이어집니다.`;
  if (status.state === 'stopped') return '이 기기의 자료와 서버의 자료를 합칠 수 없어 기기 동기화를 멈췄습니다. 이 기기를 서버에 맞추면 이어집니다.';
  if (status.choose_reason === 'rejoined') return `이 기기가 로그아웃한 사이 서버를 백업으로 되돌려, 로그아웃하기 전에 맞춘 상태에서 이어 합칠 수 없습니다. ${wait}`;
  if (status.choose_reason === 'server_restored') return `서버를 백업으로 되돌려 기기 동기화를 멈췄습니다. ${wait}`;
  return `이 기기에 백업을 복원해 기기 동기화를 멈췄습니다. ${wait}`;
}

/** Where a choice's local backup can be brought back from. */
const BACKUP_BACK = '설정 › 데이터 및 정보의 복원에서 그 파일을 고르면 바꾸기 전으로 돌아갈 수 있습니다.';
/** What stays on each device whatever is chosen. */
const DEVICE_ONLY = '공지 본문과 첨부, 알림 설정과 기록, 비밀번호·API 키·사이버캠퍼스 로그인처럼 기기에만 두는 것은 그대로입니다.';

/**
 * What a choice changes and what it keeps, the way Rhythm's confirmations of
 * a destructive action say it (docs/DESIGN.md): a local backup first for
 * 서버에 맞추기, the server's own backup first for the upload.
 */
export function choiceEffects(choice: DeviceSyncChoice, status: DeviceSyncStatus): { changes: string[]; keeps: string[] } {
  const restored = !serverWentBack(status) && status.state === 'choose';
  if (choice === 'match') {
    return {
      changes: [
        `이 기기의 ${syncedData}을 서버에 있는 그대로 바꿉니다.`,
        restored ? '복원한 자료 가운데 서버에 없거나 서버와 다른 것은 이 기기에서 사라집니다.' : '서버에 없거나 서버와 다른 이 기기의 자료는 이 기기에서 사라집니다.',
      ],
      keeps: [
        `바꾸기 전에 이 기기 전체를 로컬 백업으로 저장합니다. ${BACKUP_BACK}`,
        '서버와 다른 기기의 자료는 바뀌지 않습니다.',
        DEVICE_ONLY,
      ],
    };
  }
  return {
    changes: [
      restored ? '복원한 자료가 서버의 같은 항목을 덮고, 다른 기기도 다음 동기화 때 그 값을 받습니다.' : '이 기기의 자료가 되돌린 서버의 같은 항목을 덮고, 다른 기기도 다음 동기화 때 그 값을 받습니다.',
      '다른 기기에서 지운 항목도 이 기기에 있으면 다시 살아납니다.',
      '서버에만 있는 항목은 이 기기에도 더해집니다.',
    ],
    keeps: [
      '올리기 전에 서버가 지금 가진 자료를 서버의 백업으로 저장합니다. 서버에서 그 백업으로 되돌릴 수 있습니다.',
      '이 기기에 있는 값은 그대로 남고, 서버에만 있는 항목도 지우지 않습니다.',
      DEVICE_ONLY,
    ],
  };
}

/** What a finished choice says, with the local backup it made. */
export function choiceDone(choice: DeviceSyncChoice, status: DeviceSyncStatus, label: string): string {
  const backup = choice === 'match' && status.local_backup ? ` 바꾸기 전의 자료는 로컬 백업 ‘${status.local_backup.name}’에 있습니다.` : '';
  return `${label}를 마쳤습니다.${backup}`;
}

const count = (value: number) => `${value.toLocaleString('ko-KR')}개`;

/**
 * 합치기 미리 보기 as the confirmation's middle paragraph: what 합치기 adds, sends, logs and deletes here.
 * The numbers it puts in the conflict list add up to `conflicts`, what the merge itself logged when the
 * preview ran it: a value lost (revertible there) or a record a deletion took (listed, not brought back).
 */
export function previewText(preview: DeviceSyncPreview): string {
  if (preview.server_empty) return `서버가 비어 있어 이 기기의 자료 ${count(preview.local_records)}를 모두 올립니다.`;
  const parts: string[] = [];
  const values = preview.conflicts - preview.deleted_conflicts;
  if (preview.server_only) parts.push(`서버에만 있는 항목 ${count(preview.server_only)}를 이 기기에 더합니다.`);
  if (preview.local_only) parts.push(`이 기기에만 있는 항목 ${count(preview.local_only)}를 서버에 올립니다.`);
  if (preview.differing) parts.push(`양쪽에서 다른 항목 ${count(preview.differing)}를 합칩니다.`);
  if (values) parts.push(`이 기기의 값 ${count(values)}는 서버의 값에 밀려 충돌 목록에 남고, 거기서 되돌릴 수 있습니다.`);
  else if (preview.differing && !preview.conflicts) parts.push('충돌 목록에 남는 값은 없습니다.');
  if (preview.deleted_here) parts.push(`서버에서 지운 항목 ${count(preview.deleted_here)}는 이 기기에서도 지웁니다.`);
  if (preview.deleted_conflicts) parts.push(`지워지는 이 기기의 항목 ${count(preview.deleted_conflicts)}는 충돌 목록에 내용이 남지만 되살리지는 않습니다.`);
  if (preview.changed_here) parts.push(`이 기기에서 바꾼 항목 ${count(preview.changed_here)}는 이 기기의 값을 서버에 올립니다.`);
  if (preview.removed_here) parts.push(`이 기기에서 지운 항목 ${count(preview.removed_here)}는 서버에서도 지웁니다.`);
  return parts.length ? parts.join(' ') : '양쪽의 자료가 이미 같습니다.';
}

/** One record type's line of the preview, the counts that are not zero; last, what the merge logs (충돌). */
export function previewKindText(kind: DeviceSyncPreview['kinds'][number]): string {
  return [
    kind.server_only ? `서버에만 ${count(kind.server_only)}` : '',
    kind.local_only ? `이 기기에만 ${count(kind.local_only)}` : '',
    kind.differing ? `다름 ${count(kind.differing)}` : '',
    kind.deleted_here ? `서버에서 지움 ${count(kind.deleted_here)}` : '',
    kind.changed_here ? `이 기기에서 바꿈 ${count(kind.changed_here)}` : '',
    kind.removed_here ? `이 기기에서 지움 ${count(kind.removed_here)}` : '',
    kind.conflicts ? `충돌 ${count(kind.conflicts)}` : '',
  ].filter(Boolean).join(' · ');
}

/** What 서버 자료로 시작 replaces here, from the preview. */
export function startText(preview: DeviceSyncPreview): string {
  const lost = preview.local_only + preview.differing + preview.changed_here;
  return lost ? `이 기기에만 있거나 서버와 다른 항목 ${count(lost)}는 이 기기에서 사라집니다.` : '이 기기에만 있거나 서버와 다른 항목은 없습니다.';
}

/** The confirmation of 서버 자료로 시작, naming what changes and what is kept. */
export function startQuestion(preview: DeviceSyncPreview, origin: string): string {
  return [
    `이 기기의 자료를 ${origin}에 있는 것으로 바꾸고 기기 동기화를 켭니다.`,
    `바뀌는 것: 이 기기의 ${syncedData}. ${startText(preview)}`,
    `남는 것: 바꾸기 전에 이 기기 전체를 로컬 백업으로 저장합니다. ${BACKUP_BACK} 서버의 자료는 바뀌지 않고, ${DEVICE_ONLY}`,
    '계속할까요?',
  ].join('\n\n');
}

/** The confirmation of 합치기, with what the preview found. */
/** 합치기 when the preview found it would wait in 고르기 instead (DECISIONS D70): what pressing on does. */
export function chooseInsteadQuestion(origin: string): string {
  return [
    `이 기기가 마지막으로 맞춘 뒤 ${origin}의 서버를 백업으로 되돌려, 그때의 상태에서 이어 합칠 수 없습니다.`,
    '합치는 대신 이 기기를 로컬 백업한 뒤 고르기로 넘어갑니다: 이 기기를 서버에 맞추거나 이 기기의 자료를 서버에 올릴 수 있습니다. 계속할까요?',
  ].join('\n\n');
}

export function mergeQuestion(preview: DeviceSyncPreview, origin: string): string {
  return [
    `이 기기의 자료를 ${origin}의 자료와 합치고 기기 동기화를 켭니다.`,
    previewText(preview),
    '합치기 전에 이 기기 전체를 로컬 백업으로 저장합니다. 계속할까요?',
  ].join('\n\n');
}

// The fields a conflict names most often, by their column; any other shows as the column.
const fields: Record<string, string> = {
  title: '제목', name: '이름', description: '설명', body_md: '본문', status: '상태', priority: '우선순위',
  due_at: '마감', due_all_day: '종일 마감', reminder_minutes: '알림', project_id: '폴더', goal_id: '목표',
  splittable: '나누기', min_session_min: '한 번의 최소 시간', max_session_min: '한 번의 최대 시간',
  start_at: '시작', end_at: '끝', start_date: '시작일', end_date: '종료일', rrule: '반복', time_zone: '시간대',
  location: '장소', kind: '종류', term_id: '학기', course_key: '과목',
  theme: '화면 테마', clock_format: '시간 표시', auto_trash_months: '오래된 공지 정리', calendar_all_deadlines: '모든 공지의 마감 표시',
  enabled: '켜기', selected: '선택', feedback: '관심 표시',
};

/** The conflict's field in Korean, or its column when it has no Korean name here. */
export function fieldLabel(field: string): string {
  return fields[field] ?? field;
}

const TEXT_CHARS = 60;

/** A value of a conflict as words: times in the clock format, text quoted and cut. */
export function valueText(value: unknown, format: ClockFormat): string {
  if (value === null || value === undefined || value === '') return '없음';
  if (typeof value === 'boolean') return value ? '예' : '아니요';
  if (typeof value === 'number') return value.toLocaleString('ko-KR');
  if (typeof value === 'string') {
    if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(value)) return archiveDate(value, format);
    if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return archiveDate(value);
    const text = value.replace(/\s+/g, ' ').trim();
    return `“${[...text].length > TEXT_CHARS ? `${[...text].slice(0, TEXT_CHARS).join('')}…` : text}”`;
  }
  const json = JSON.stringify(value);
  return json.length > TEXT_CHARS ? `${json.slice(0, TEXT_CHARS)}…` : json;
}

/** What a conflict lost, in one sentence. */
export function conflictText(entry: DeviceSyncConflict, format: ClockFormat): string {
  if (entry.field === null) return '다른 기기에서 지워 이 기기에서 바꾼 내용이 남지 않았습니다. 지운 항목은 되살리지 않습니다.';
  return `${fieldLabel(entry.field)}: 내 값 ${valueText(entry.mine, format)} → 남은 값 ${valueText(entry.kept, format)}`;
}
