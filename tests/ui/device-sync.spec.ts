import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, dialogMessages, mockDesktop, navigate } from './fixture';
import { ACCOUNT_PASSWORD, ACCOUNT_SERVER, changeDeviceSync, deviceSyncListening, deviceSyncState, emitDeviceSyncChanged, failDeviceSyncNext, mockDeviceSync, syncAccount, syncConflict, syncDevice, type DeviceSyncFixtureOptions } from './device-sync-fixture';

// 설정 › 기기 동기화 (DeviceSyncSettings.svelte, task C25). Only the IPC
// boundary is mocked (device-sync-fixture.ts): nothing here reaches a sync
// server or a credential store. A device joins by logging in to a Rhythm 계정
// (DECISIONS U48: no pairing); the account's own forms are
// device-sync-account.spec.ts.

const ORIGIN = ACCOUNT_SERVER;
// PHASE5-PLAN §2.9, with the account's server (DECISIONS U48).
const KEPT_HERE = '기기 동기화를 켜지 않으면 개인 자료는 이 기기에만 있습니다.';
const SENT = '켜면 계획·할 일·노트·공지 상태(읽음·저장·관심 표시·휴지통)·직접 넣은 관심사·사이버캠퍼스 과제 목록·열람실 설정·앱 설정이 로그인한 Rhythm 계정의 서버로 갑니다.';
const NOT_SENT = '비밀번호·API 키·공지 본문과 첨부·알림 기록은 보내지 않습니다. 사이버캠퍼스 로그인은 설정 › 사이버캠퍼스에서 서버에 맡길 때만 이 계정의 열쇠로 잠가 보내고, 그 뒤로는 서버가 강의 공지와 첨부를 가져와 이 계정의 기기로 보냅니다. AI 도우미로 누른 작업은 동의한 뒤에만 보내고, 계정 서버가 실행하거나 ChatGPT가 연결된 다른 기기에 맡길 때는 그 글이 이 계정의 서버를 거칩니다.';
const LOGGED_IN = '로그인했습니다. 합치기를 누르면 이 기기를 로컬 백업한 뒤 이 기기의 자료와 계정의 자료를 합쳐 동기화를 시작합니다. 서버 자료로 시작할 수도 있습니다.';

async function open(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await mockDesktop(page);
  await mockDeviceSync(page, options);
  await page.goto('/');
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '기기 동기화', exact: true }).click();
  await expect(page.getByRole('heading', { level: 2, name: '기기 동기화', exact: true })).toBeVisible();
  await expect(badge(page)).toBeVisible();
}

const pane = (page: Page) => page.locator('#device-sync-settings');
const stateGroup = (page: Page) => page.getByRole('group', { name: '기기 동기화 상태', exact: true });
const badge = (page: Page) => page.locator('#device-sync-state');
const feedback = (page: Page) => pane(page).locator('.archive-feedback');
const alert = (page: Page) => pane(page).locator('.archive-error');
const button = (page: Page, name: string) => pane(page).getByRole('button', { name, exact: true });
const conflictRows = (page: Page) => page.locator('#device-sync-conflicts > li');
const deviceRows = (page: Page) => page.locator('#device-sync-devices > li');
const syncCalls = (page: Page) => page.evaluate(() => (window as any).__fixture.calls.map((call: any) => call.command).filter((command: string) => command.startsWith('device_sync_')));
const overflow = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
// Whether a code shows anywhere: in the page's markup or in a field's value.
const onScreen = (page: Page, code: string) => page.evaluate((code) => {
  const bare = (text: string) => text.toUpperCase().replace(/[\s-]/g, '');
  return bare(document.documentElement.outerHTML).includes(bare(code))
    || [...document.querySelectorAll('input, textarea')].some((field) => bare((field as HTMLInputElement).value).includes(bare(code)));
}, code);

test('기기 동기화 is listed before 데이터 및 정보 and, while off, says what would leave the device and asks nothing of a server', async ({ page }) => {
  await open(page);
  const panes = await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button').allTextContents();
  expect(panes.slice(-2)).toEqual(['기기 동기화', '데이터 및 정보']);
  await expect(page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '기기 동기화', exact: true })).toHaveAttribute('aria-current', 'page');

  await expect(badge(page)).toHaveText('꺼짐');
  await expect(stateGroup(page)).toContainText('꺼져 있습니다. 로그인한 뒤 합치기를 누르면 켜집니다.');
  const scope = page.getByRole('group', { name: '보내는 것과 보내지 않는 것', exact: true });
  await expect(scope.locator('p')).toHaveText([KEPT_HERE, SENT, NOT_SENT]);
  // The first screen is the account's, with no way to choose another and no address to type (DECISIONS U48).
  await expect(page.getByRole('form', { name: 'Rhythm 계정 로그인', exact: true })).toBeVisible();
  for (const label of ['아이디', '비밀번호', '기기 이름']) await expect(page.getByLabel(label, { exact: true })).toBeVisible();
  for (const label of ['서버 주소', '짝짓기 코드']) await expect(page.getByLabel(label, { exact: true })).toHaveCount(0);
  await expect(pane(page).getByRole('group', { name: '연결 방식', exact: true })).toHaveCount(0);
  for (const name of ['내 서버와 짝짓기', '짝짓기', '새 기기 연결']) await expect(button(page, name)).toHaveCount(0);
  for (const title of ['연결 방식', '짝짓기', '합치기', '충돌', '기기', '로그아웃', '연결 끊기']) await expect(pane(page).getByRole('heading', { level: 3, name: title, exact: true })).toHaveCount(0);
  // Off: the status is read (by the pane and by the sidebar's line) and nothing else, so no request leaves for a server (I1).
  expect([...new Set(await syncCalls(page))]).toEqual(['device_sync_status']);
  expect(await deviceSyncListening(page)).toBe(true);
});

test('a login leaves sync off until 합치기, names the account and asks nothing more of the server', async ({ page }) => {
  await open(page, { accounts: [syncAccount()] });
  await page.getByLabel('아이디', { exact: true }).fill('minji');
  await page.getByLabel('비밀번호', { exact: true }).fill(ACCOUNT_PASSWORD);
  await page.getByLabel('기기 이름', { exact: true }).fill('  연구실 노트북 ');
  await button(page, '로그인').click();
  await expect(stateGroup(page)).toContainText(LOGGED_IN);
  await expect(stateGroup(page)).toContainText(ORIGIN);
  await expect(stateGroup(page)).toContainText('아이디 minji · 이 기기의 이름 연구실 노트북');
  await expect(badge(page)).toHaveText('꺼짐');
  await expect(button(page, '합치기')).toBeFocused();
  await expect(feedback(page)).toHaveText('로그인했습니다.');
  await expect(page.getByRole('form', { name: 'Rhythm 계정 로그인', exact: true })).toHaveCount(0);
  await expect(pane(page).getByRole('heading', { level: 3, name: '로그아웃', exact: true })).toBeVisible();
  expect(await deviceSyncState(page)).toMatchObject({ state: 'off', paired: true, origin: ORIGIN, deviceName: '연구실 노트북' });
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
  expect([...new Set(await syncCalls(page))]).toEqual(['device_sync_status', 'device_sync_account_login']);
});

test('a device without an OS credential store cannot log in', async ({ page }) => {
  await open(page, { tokenStorage: false });
  await expect(page.locator('#device-sync-no-store')).toHaveText('이 기기에는 동기화 토큰을 둘 운영체제 보안 저장소가 없어 기기 동기화를 쓸 수 없습니다.');
  for (const label of ['아이디', '비밀번호', '기기 이름']) await expect(page.getByLabel(label, { exact: true })).toBeDisabled();
  await expect(button(page, '로그인')).toBeDisabled();
  await expect(button(page, '초대 코드로 시작')).toBeDisabled();
  await expect(page.getByRole('group', { name: '보내는 것과 보내지 않는 것', exact: true }).locator('p')).toHaveText([KEPT_HERE, SENT, NOT_SENT]);
});

test('합치기 asks first, then turns sync on with what the first round logged', async ({ page }) => {
  await open(page, { state: 'off', paired: true, mergeConflicts: [syncConflict()] });
  await expect(stateGroup(page)).toContainText('로그인했습니다. 합치기를 누르면');
  await expect(page.locator('#device-sync-merge-detail')).toContainText('같은 항목이 양쪽에서 다르면 서버의 값이 남고 이 기기의 값은 충돌 목록에 남아 되돌릴 수 있습니다.');

  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain(`이 기기의 자료를 ${ORIGIN}의 자료와 합치고 기기 동기화를 켭니다.`);
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
  await expect(badge(page)).toHaveText('꺼짐');

  await answerDialogs(page, 'ok');
  await button(page, '합치기').click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText(/^기기 동기화를 켰습니다\. 이 기기의 자료와 서버의 자료를 합쳤습니다\. 합치기 전의 자료는 로컬 백업 ‘rhythm-\d{8}T\d{6}Z-merge\.rhythm-backup’에 있습니다\.$/);
  await expect(page.locator('#device-sync-summary')).toHaveText(/^마지막 동기화 .+ · 보내지 않은 변경 0개 · 되돌리지 않은 충돌 1개$/);
  await expect(button(page, '지금 동기화')).toBeFocused();
  await expect(conflictRows(page)).toHaveCount(1);
  await expect(conflictRows(page).first()).toContainText('할 일 · 자료구조 과제');
  await expect(conflictRows(page).first()).toContainText('제목: 내 값 “자료구조 과제 (내 기기)” → 남은 값 “자료구조 과제”');
  for (const title of ['보내는 것과 보내지 않는 것', '합치기']) await expect(pane(page).getByRole('heading', { level: 3, name: title, exact: true })).toHaveCount(0);
  expect((await deviceSyncState(page)).state).toBe('on');
});

test("지금 동기화 and 일시 중지 follow the status, the loop's announcements and its problems", async ({ page }) => {
  await open(page, { state: 'on', lastSuccessAt: '2026-11-24T00:50:00.000Z', pending: 2, clockSkewMinutes: -7 });
  await expect(badge(page)).toHaveText('켜짐');
  await expect(page.locator('#device-sync-summary')).toContainText('보내지 않은 변경 2개');
  await expect(page.locator('#device-sync-clock')).toContainText('이 기기의 시계가 서버와 7분 다릅니다.');
  await expect(page.locator('#device-sync-no-conflicts')).toHaveText('충돌이 없습니다.');
  // Opening the pane asks the server nothing: the device list waits for a press.
  expect((await syncCalls(page)).filter((command) => command !== 'device_sync_status')).toEqual(['device_sync_conflicts']);

  await button(page, '지금 동기화').click();
  await expect(feedback(page)).toHaveText('이 기기와 서버를 맞췄습니다.');
  await expect(page.locator('#device-sync-summary')).toContainText('보내지 않은 변경 0개');

  // The loop's rounds reach the pane as device-sync://status.
  await changeDeviceSync(page, { pending: 3 });
  await expect(page.locator('#device-sync-summary')).toContainText('보내지 않은 변경 3개');

  await changeDeviceSync(page, { offline: true }, true);
  await button(page, '지금 동기화').click();
  await expect(alert(page)).toHaveText('서버에 연결하지 못했습니다. 네트워크가 돌아오면 다시 맞춥니다.');
  await expect(badge(page)).toHaveText('오프라인');
  await expect(page.locator('#device-sync-message')).toHaveClass(/error-text/);
  await changeDeviceSync(page, { offline: false }, true);

  await failDeviceSyncNext(page, 'device_sync_now', { code: 'maintenance', message: '백업이나 복원이 진행 중입니다. 끝난 뒤 다시 시도해 주세요.', issues: [] });
  await button(page, '지금 동기화').click();
  await expect(alert(page)).toHaveText('백업이나 복원이 진행 중입니다. 끝난 뒤 다시 시도해 주세요.');

  await button(page, '일시 중지').click();
  await expect(badge(page)).toHaveText('일시 중지');
  await expect(button(page, '다시 켜기')).toBeFocused();
  await expect(button(page, '지금 동기화')).toHaveCount(0);
  await expect(page.locator('#device-sync-message')).toHaveText('일시 중지했습니다. 다시 켜면 그동안 바뀐 내용을 맞춥니다.');
  await expect(feedback(page)).toHaveText('일시 중지했습니다. 그동안 바뀐 내용은 다시 켤 때 맞춥니다.');
  expect((await deviceSyncState(page)).state).toBe('paused');

  await button(page, '다시 켜기').click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(button(page, '일시 중지')).toBeFocused();
  await expect(button(page, '지금 동기화')).toBeVisible();
  await expect(feedback(page)).toHaveText('기기 동기화를 다시 켰습니다.');
});

test('states that need the person say so and offer no round', async ({ page }) => {
  await open(page, { state: 'on', devices: [syncDevice()] });
  for (const [state, label, message] of [
    ['choose', '고르기 필요', '백업을 복원해 동기화를 멈췄습니다. 이 기기를 서버에 맞출지, 복원한 자료를 서버에 올릴지 골라 주세요.'],
    ['upgrade', '업데이트 필요', '앱을 업데이트해야 동기화가 이어집니다.'],
    ['stopped', '멈춤', '이 기기의 자료와 서버의 자료를 합칠 수 없어 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다.'],
    ['revoked', '폐기됨', '이 기기의 로그인이 끊겼습니다. 다시 쓰려면 로그아웃한 뒤 다시 로그인해 주세요.'],
  ] as const) {
    await changeDeviceSync(page, { state });
    await expect(badge(page)).toHaveText(label);
    await expect(page.locator('#device-sync-message')).toHaveText(message);
    await expect(page.locator('#device-sync-message')).toHaveClass(/error-text/);
    await expect(button(page, '지금 동기화')).toHaveCount(0);
    await expect(button(page, '일시 중지')).toHaveCount(0);
    await expect(button(page, '로그아웃')).toBeVisible();
    await expect(pane(page).getByRole('heading', { level: 3, name: '기기', exact: true })).toHaveCount(state === 'revoked' ? 0 : 1);
  }
  // A token lost (a Linux development build after a reboot) is a problem of the status.
  await changeDeviceSync(page, { state: 'on', tokenSaved: false });
  await expect(page.locator('#device-sync-message')).toHaveText('이 기기에 동기화 토큰이 없습니다. 로그아웃한 뒤 다시 로그인해 주세요.');
});

test("a lost value goes back as this device's change, deletions stay, and a new round's entries show", async ({ page }) => {
  const entries = [
    syncConflict({ id: 4 }),
    syncConflict({ id: 3, kind: 'settings', label: '앱 설정', title: null, key: ['1'], field: 'theme', mine: 'dark', kept: 'light' }),
    syncConflict({ id: 2, kind: 'context_document', label: '노트', title: '시험 범위', field: null, mine: { title: '시험 범위', body_md: '1–5장' }, kept: null, revertible: false }),
    syncConflict({ id: 1, title: '보고서', field: 'priority', mine: 3, kept: 1, reverted_at: '2026-11-24T00:40:00.000Z', revertible: false }),
  ];
  await open(page, { state: 'on', lastSuccessAt: '2026-11-24T00:50:00.000Z', conflicts: entries, refuseRevert: [3] });
  await expect(conflictRows(page)).toHaveCount(4);
  await expect(page.locator('#device-sync-summary')).toContainText('되돌리지 않은 충돌 3개');
  await expect(conflictRows(page).nth(0)).toContainText('할 일 · 자료구조 과제');
  await expect(conflictRows(page).nth(1)).toContainText('앱 설정');
  await expect(conflictRows(page).nth(1)).toContainText('화면 테마: 내 값 “dark” → 남은 값 “light”');
  await expect(conflictRows(page).nth(2)).toContainText('노트 · 시험 범위');
  await expect(conflictRows(page).nth(2)).toContainText('다른 기기에서 지워 이 기기에서 바꾼 내용이 남지 않았습니다. 지운 항목은 되살리지 않습니다.');
  await expect(conflictRows(page).nth(3)).toContainText('우선순위: 내 값 3 → 남은 값 1');
  await expect(conflictRows(page).nth(3)).toContainText('내 값으로 되돌림');
  await expect(conflictRows(page).getByRole('button', { name: '내 값으로 되돌리기', exact: true })).toHaveCount(2);
  for (const row of [2, 3]) await expect(conflictRows(page).nth(row).getByRole('button')).toHaveCount(0);

  await conflictRows(page).nth(0).getByRole('button', { name: '내 값으로 되돌리기', exact: true }).click();
  await expect(feedback(page)).toHaveText('내 값으로 되돌렸습니다. 다음 동기화 때 서버에 올립니다.');
  await expect(conflictRows(page).nth(0)).toContainText('내 값으로 되돌림');
  await expect(conflictRows(page).nth(0).getByRole('button')).toHaveCount(0);
  await expect(pane(page).getByRole('heading', { level: 3, name: '충돌', exact: true })).toBeFocused();
  await expect(page.locator('#device-sync-summary')).toContainText('보내지 않은 변경 1개 · 되돌리지 않은 충돌 2개');
  expect((await deviceSyncState(page)).conflicts.find((entry) => entry.id === 4)?.reverted_at).not.toBeNull();

  // A revert that would break a rule is refused whole and the list is read again.
  const reads = await callCount(page, 'device_sync_conflicts');
  await conflictRows(page).nth(1).getByRole('button', { name: '내 값으로 되돌리기', exact: true }).click();
  await expect(alert(page)).toHaveText('되돌리면 다른 일정이나 자료와 맞지 않아 되돌리지 못했습니다.');
  await expect.poll(() => callCount(page, 'device_sync_conflicts')).toBeGreaterThan(reads);
  await expect(conflictRows(page).nth(1).getByRole('button', { name: '내 값으로 되돌리기', exact: true })).toBeVisible();

  // Another round logs one more: device-sync://changed reads the list again.
  const state = await deviceSyncState(page);
  await changeDeviceSync(page, { conflicts: [...state.conflicts, syncConflict({ id: 5, title: '실험 보고서', field: 'due_at', mine: '2026-11-30T14:59:00.000Z', kept: '2026-12-01T14:59:00.000Z' })] }, true);
  await emitDeviceSyncChanged(page, { conflicts: 1 });
  await expect(conflictRows(page)).toHaveCount(5);
  await expect(conflictRows(page).nth(0)).toContainText('할 일 · 실험 보고서');
  await expect(conflictRows(page).nth(0)).toContainText(/마감: 내 값 2026년 11월 \d+일 .+ → 남은 값 2026년 12월 \d+일 .+/);
});

test('a long conflict list shows its first ten until asked for all', async ({ page }) => {
  const entries = Array.from({ length: 12 }, (_, index) => syncConflict({ id: index + 1, title: `할 일 ${index + 1}` }));
  await open(page, { state: 'on', conflicts: entries });
  await expect(conflictRows(page)).toHaveCount(10);
  const more = button(page, '12건 모두 보기');
  await expect(more).toHaveAttribute('aria-expanded', 'false');
  await more.click();
  await expect(conflictRows(page)).toHaveCount(12);
  await expect(button(page, '처음 10건만 보기')).toHaveAttribute('aria-expanded', 'true');
});

test('the device list loads on a press, revokes another device and says how another one logs in', async ({ page }) => {
  const tablet = syncDevice({ id: '0193a5f0-3333-7000-8000-000000000003', name: '태블릿', revoked_at: '2026-11-22T10:00:00.000Z' });
  await open(page, { state: 'on', devices: [syncDevice(), tablet] });
  expect(await callCount(page, 'device_sync_devices')).toBe(0);
  await button(page, '기기 목록 보기').click();
  await expect(deviceRows(page)).toHaveCount(3);
  await expect(deviceRows(page).nth(0)).toContainText('연구실 노트북이 기기');
  await expect(deviceRows(page).nth(0).getByRole('button')).toHaveCount(0);
  await expect(deviceRows(page).nth(1)).toContainText('집 데스크톱');
  await expect(deviceRows(page).nth(1)).toContainText('마지막 접속');
  await expect(deviceRows(page).nth(2)).toContainText('연결 끊김');
  await expect(deviceRows(page).nth(2).getByRole('button')).toHaveCount(0);

  await answerDialogs(page, 'cancel');
  await button(page, '집 데스크톱 연결 끊기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('‘집 데스크톱’ 기기의 연결을 끊습니다. 그 기기는 더 이상 동기화하지 못하고, 다시 쓰려면 다시 로그인해야 합니다.');
  expect(await callCount(page, 'device_sync_revoke_device')).toBe(0);
  await answerDialogs(page, 'ok');
  await button(page, '집 데스크톱 연결 끊기').click();
  await expect(feedback(page)).toHaveText('‘집 데스크톱’ 기기의 연결을 끊었습니다.');
  await expect(deviceRows(page).nth(1)).toContainText('연결 끊김');
  await expect(button(page, '집 데스크톱 연결 끊기')).toHaveCount(0);
  expect((await deviceSyncState(page)).devices.find((device) => device.name === '집 데스크톱')?.revoked_at).not.toBeNull();

  // 새 기기 연결: another device logs in to the same account; no code is made (DECISIONS U48).
  await expect(page.locator('#device-sync-new-login')).toHaveText('다른 기기에서 설정 › 기기 동기화를 열고 아이디 minji와 비밀번호로 로그인합니다.');
  for (const name of ['새 기기 연결', '코드 숨기기']) await expect(button(page, name)).toHaveCount(0);

  // A server out of reach.
  await changeDeviceSync(page, { offline: true }, true);
  await button(page, '기기 목록 다시 불러오기').click();
  await expect(alert(page)).toHaveText('서버에 연결하지 못했습니다. 네트워크를 확인해 주세요.');
});

test('로그아웃 leaves the server, revoked or out of reach, and keeps every record', async ({ page }) => {
  await open(page, { state: 'revoked', conflicts: [syncConflict()] });
  await expect(badge(page)).toHaveText('폐기됨');
  await expect(conflictRows(page)).toHaveCount(1);

  await answerDialogs(page, 'cancel');
  await button(page, '로그아웃').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('이 기기와 서버의 자료는 그대로 남습니다.');
  expect(await callCount(page, 'device_sync_disconnect')).toBe(0);

  await answerDialogs(page, 'ok');
  await button(page, '로그아웃').click();
  await expect(badge(page)).toHaveText('꺼짐');
  await expect(feedback(page)).toHaveText('로그아웃했습니다. 이 기기와 서버의 자료는 그대로 남아 있고, 다시 로그인해 합치면 로그아웃하기 전에 맞춘 상태에서 이어 합칩니다.');
  // The way back in is the same account's login.
  await expect(page.getByLabel('아이디', { exact: true })).toHaveValue('minji');
  await expect(page.getByLabel('비밀번호', { exact: true })).toBeFocused();
  await expect(page.getByRole('group', { name: '보내는 것과 보내지 않는 것', exact: true }).locator('p')).toHaveText([KEPT_HERE, SENT, NOT_SENT]);
  await expect(conflictRows(page)).toHaveCount(0);
  expect(await deviceSyncState(page)).toMatchObject({ state: 'off', paired: false, origin: null, conflicts: [] });

  // Logged in and merged again, then out while the server cannot be reached: the device leaves anyway.
  await page.getByLabel('비밀번호', { exact: true }).fill(ACCOUNT_PASSWORD);
  await page.getByLabel('기기 이름', { exact: true }).fill('연구실 노트북');
  await button(page, '로그인').click();
  await expect(feedback(page)).toHaveText('로그인했습니다.');
  await answerDialogs(page, 'ok');
  await button(page, '합치기').click();
  await expect(badge(page)).toHaveText('켜짐');
  await changeDeviceSync(page, { offline: true }, true);
  await answerDialogs(page, 'ok');
  await button(page, '로그아웃').click();
  await expect(badge(page)).toHaveText('꺼짐');
  const state = await deviceSyncState(page);
  expect(state.paired).toBe(false);
  // The server never heard: its row for this device stays as it was.
  expect(state.devices.filter((device) => device.revoked_at === null).map((device) => device.name)).toEqual(['연구실 노트북']);
});

test('the pane fits a narrow window, on and off', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await open(page, {
    state: 'on', origin: 'https://a-rather-long-sync-server-host-name.tailnet-example-name.ts.net', clockSkewMinutes: 12, devices: [syncDevice()],
    conflicts: [syncConflict(), syncConflict({ id: 2, title: '아주 긴 제목의 할 일 '.repeat(4), mine: '긴 값 '.repeat(20), kept: '다른 긴 값 '.repeat(20) })],
  });
  expect(await overflow(page)).toBe(false);
  await button(page, '기기 목록 보기').click();
  await expect(deviceRows(page)).toHaveCount(2);
  await expect(page.locator('#device-sync-new-login')).toBeVisible();
  expect(await overflow(page)).toBe(false);
  for (const name of ['지금 동기화', '로그아웃']) {
    await button(page, name).scrollIntoViewIfNeeded();
    await expect(button(page, name)).toBeInViewport();
  }
  await answerDialogs(page, 'ok');
  await button(page, '로그아웃').click();
  await expect(page.getByRole('form', { name: 'Rhythm 계정 로그인', exact: true })).toBeVisible();
  expect(await overflow(page)).toBe(false);
  const paneBox = await pane(page).boundingBox();
  for (const label of ['아이디', '비밀번호', '기기 이름']) {
    const box = await page.getByLabel(label, { exact: true }).boundingBox();
    expect(box!.x + box!.width).toBeLessThanOrEqual(paneBox!.x + paneBox!.width + 1);
  }
});

test('a conflict list past 200 entries reads the older ones when asked', async ({ page }) => {
  const entries = Array.from({ length: 250 }, (_, index) => syncConflict({ id: index + 1, title: `할 일 ${index + 1}` }));
  await open(page, { state: 'on', conflicts: entries });
  await expect(page.locator('#device-sync-summary')).toContainText('되돌리지 않은 충돌 250개');
  await expect(conflictRows(page)).toHaveCount(10);
  // The list read the newest 200: it says so instead of "all".
  await expect(button(page, '250건 모두 보기')).toHaveCount(0);
  await button(page, '최근 200건 보기').click();
  await expect(conflictRows(page)).toHaveCount(200);
  await expect(conflictRows(page).nth(0)).toContainText('할 일 · 할 일 250');
  const reads = await callCount(page, 'device_sync_conflicts');
  await button(page, '이전 기록 더 불러오기').click();
  await expect(conflictRows(page)).toHaveCount(250);
  await expect(conflictRows(page).nth(249)).toContainText('할 일 · 할 일 1');
  expect(await callCount(page, 'device_sync_conflicts')).toBe(reads + 1);
  expect(await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'device_sync_conflicts').at(-1).args)).toEqual({ limit: 400 });
  await expect(button(page, '이전 기록 더 불러오기')).toHaveCount(0);
  await expect(button(page, '처음 10건만 보기')).toBeVisible();
});
