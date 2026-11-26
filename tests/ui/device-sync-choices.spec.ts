import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, cybercampusTask, dialogMessages, mockDesktop, navigate } from './fixture';
import { changePlannerNote, changePlannerTask, mockPlanner, plannerNote, plannerTask } from './planner-fixture';
import { ACCOUNT_PASSWORD, ACCOUNT_SERVER, changeDeviceSync, deviceSyncState, emitDeviceSyncChanged, failDeviceSyncNext, mockDeviceSync, syncAccount, type DeviceSyncFixtureOptions } from './device-sync-fixture';

// 기기 동기화's choices and reach (task C26; PHASE5-PLAN §2.7, §2.8): 합치기
// 미리 보기 before 합치기 and 서버 자료로 시작, the choice dialog after a
// restore here or of the server and in 멈춤 (DeviceSyncChoice.svelte), the
// sidebar's one line while sync needs the person, the open screens read
// again on device-sync://changed, and 서버와 같은지 확인 (task Z4). Only the IPC boundary is mocked
// (device-sync-fixture.ts): nothing here reaches a sync server. Every device is a Rhythm 계정's
// (DECISIONS U48).

const ORIGIN = ACCOUNT_SERVER;
const BACKUP = (reason: string) => new RegExp(`로컬 백업 ‘rhythm-\\d{8}T\\d{6}Z-${reason}\\.rhythm-backup’에 있습니다`);

async function start(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await mockDesktop(page);
  await mockDeviceSync(page, options);
  await page.goto('/');
}

async function open(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await start(page, options);
  await openPane(page);
}

async function openPane(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '기기 동기화', exact: true }).click();
  await expect(badge(page)).toBeVisible();
}

const pane = (page: Page) => page.locator('#device-sync-settings');
const badge = (page: Page) => page.locator('#device-sync-state');
const feedback = (page: Page) => pane(page).locator('.archive-feedback');
const alert = (page: Page) => pane(page).locator('.archive-error');
const button = (page: Page, name: string) => pane(page).getByRole('button', { name, exact: true });
const dialog = (page: Page) => page.getByRole('dialog', { name: '기기 동기화 이어 가기', exact: true });
const option = (page: Page, name: string) => dialog(page).getByRole('region', { name, exact: true });
const sidebar = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const line = (page: Page) => sidebar(page).locator('.device-sync-row');
const calls = (page: Page) => page.evaluate(() => (window as any).__fixture.calls.map((call: any) => call.command).filter((command: string) => command.startsWith('device_sync_')));

test('합치기 reads the preview first and confirms with what it found', async ({ page }) => {
  await open(page, { state: 'off', paired: true });
  // A preview that cannot reach the server merges nothing and asks nothing.
  await failDeviceSyncNext(page, 'device_sync_preview', { code: 'offline', message: '서버에 연결하지 못했습니다. 네트워크를 확인해 주세요.', issues: [] });
  await button(page, '합치기').click();
  await expect(alert(page)).toHaveText('서버에 연결하지 못했습니다. 네트워크를 확인해 주세요.');
  expect(await dialogMessages(page)).toEqual([]);
  expect(await callCount(page, 'device_sync_merge')).toBe(0);

  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toBe([
    `이 기기의 자료를 ${ORIGIN}의 자료와 합치고 기기 동기화를 켭니다.`,
    '서버에만 있는 항목 4개를 이 기기에 더합니다. 이 기기에만 있는 항목 1개를 서버에 올립니다. 양쪽에서 다른 항목 2개를 합칩니다. 이 기기의 값 2개는 서버의 값에 밀려 충돌 목록에 남고, 거기서 되돌릴 수 있습니다. 서버에서 지운 항목 1개는 이 기기에서도 지웁니다. 지워지는 이 기기의 항목 1개는 충돌 목록에 내용이 남지만 되살리지는 않습니다.',
    '합치기 전에 이 기기 전체를 로컬 백업으로 저장합니다. 계속할까요?',
  ].join('\n\n'));
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
  await expect(badge(page)).toHaveText('꺼짐');
  // What it found stays on screen, by record type.
  const preview = page.locator('#device-sync-preview');
  await expect(preview).toContainText('합치기 미리 보기');
  await expect(preview).toContainText('서버 12개 · 이 기기 9개.');
  await expect(preview.getByRole('list', { name: '항목별 미리 보기', exact: true }).locator('li')).toHaveText(['할 일서버에만 3개 · 이 기기에만 1개 · 다름 2개 · 충돌 2개', '공지 상태서버에만 1개 · 서버에서 지움 1개 · 충돌 1개']);

  await answerDialogs(page, 'ok');
  await button(page, '합치기').click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText(BACKUP('merge'));
  await expect(page.locator('#device-sync-backup')).toContainText(/rhythm-\d{8}T\d{6}Z-merge\.rhythm-backup/);
  await expect(preview).toHaveCount(0);
  expect(await calls(page)).toContain('device_sync_preview');
});

test('a device logged in again with the base it kept says what it changed and removed meanwhile', async ({ page }) => {
  // DECISIONS D66: the preview counts three ways from the kept base.
  await open(page, {
    state: 'off',
    paired: true,
    preview: {
      server_records: 12, local_records: 11, server_only: 1, local_only: 0, differing: 0, deleted_here: 0, changed_here: 3, removed_here: 1,
      conflicts: 0, deleted_conflicts: 0,
      kinds: [
        { kind: 'task', label: '할 일', server_only: 1, local_only: 0, differing: 0, deleted_here: 0, changed_here: 3, removed_here: 0, conflicts: 0 },
        { kind: 'task_dependency', label: '할 일 순서', server_only: 0, local_only: 0, differing: 0, deleted_here: 0, changed_here: 0, removed_here: 1, conflicts: 0 },
      ],
    },
  });
  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('서버에만 있는 항목 1개를 이 기기에 더합니다. 이 기기에서 바꾼 항목 3개는 이 기기의 값을 서버에 올립니다. 이 기기에서 지운 항목 1개는 서버에서도 지웁니다.');
  const preview = page.locator('#device-sync-preview');
  await expect(preview.getByRole('list', { name: '항목별 미리 보기', exact: true }).locator('li')).toHaveText(['할 일서버에만 1개 · 이 기기에서 바꿈 3개', '할 일 순서이 기기에서 지움 1개']);
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
});

test('합치기 counts for the conflict list what the merge logs there, not every record that differs', async ({ page }) => {
  // Lane Z (Z5): two devices made their default records apart. Four differ, only in values the merge takes
  // the later of, so the merge logs nothing; the confirmation said four went to the conflict list.
  await open(page, {
    state: 'off',
    paired: true,
    preview: {
      server_records: 30, local_records: 28, server_only: 2, local_only: 0, differing: 4, deleted_here: 0, changed_here: 0, removed_here: 0,
      conflicts: 0, deleted_conflicts: 0,
      kinds: [
        { kind: 'owner', label: '계획 설정', server_only: 0, local_only: 0, differing: 1, deleted_here: 0, changed_here: 0, removed_here: 0, conflicts: 0 },
        { kind: 'task', label: '할 일', server_only: 1, local_only: 0, differing: 0, deleted_here: 0, changed_here: 0, removed_here: 0, conflicts: 0 },
      ],
    },
  });
  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('서버에만 있는 항목 2개를 이 기기에 더합니다. 양쪽에서 다른 항목 4개를 합칩니다. 충돌 목록에 남는 값은 없습니다.\n\n');
  const preview = page.locator('#device-sync-preview');
  await expect(preview.getByRole('list', { name: '항목별 미리 보기', exact: true }).locator('li')).toHaveText(['계획 설정다름 1개', '할 일서버에만 1개']);
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
});

test('합치기 counts a value the repair after the merge logs, of a record that differed in nothing', async ({ page }) => {
  // Lane Z (Z4): a task in this device's own Inbox moves to the server's (the repair logs its folder), and a
  // setting both changed keeps the server's value: two values in the conflict list.
  await open(page, {
    state: 'off',
    paired: true,
    preview: {
      server_records: 30, local_records: 29, server_only: 2, local_only: 1, differing: 4, deleted_here: 0, changed_here: 0, removed_here: 0,
      conflicts: 2, deleted_conflicts: 0,
      kinds: [
        { kind: 'task', label: '할 일', server_only: 1, local_only: 1, differing: 0, deleted_here: 0, changed_here: 0, removed_here: 0, conflicts: 1 },
        { kind: 'settings', label: '앱 설정', server_only: 0, local_only: 0, differing: 1, deleted_here: 0, changed_here: 0, removed_here: 0, conflicts: 1 },
      ],
    },
  });
  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('이 기기에만 있는 항목 1개를 서버에 올립니다. 양쪽에서 다른 항목 4개를 합칩니다. 이 기기의 값 2개는 서버의 값에 밀려 충돌 목록에 남고, 거기서 되돌릴 수 있습니다.\n\n');
  const preview = page.locator('#device-sync-preview');
  await expect(preview.getByRole('list', { name: '항목별 미리 보기', exact: true }).locator('li')).toHaveText(['할 일서버에만 1개 · 이 기기에만 1개 · 충돌 1개', '앱 설정다름 1개 · 충돌 1개']);
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
});

test('an empty server takes everything, as the confirmation says', async ({ page }) => {
  await open(page, { state: 'off', paired: true, preview: { server_empty: true, server_records: 0, local_records: 9, server_only: 0, local_only: 9, differing: 0, deleted_here: 0, changed_here: 0, removed_here: 0, conflicts: 0, deleted_conflicts: 0, kinds: [] } });
  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('서버가 비어 있어 이 기기의 자료 9개를 모두 올립니다.');
});

test('서버 자료로 시작 names what it replaces and keeps, backs up first and turns sync on', async ({ page }) => {
  await open(page, { state: 'off', paired: true, preview: { local_only: 2, differing: 3 } });
  await expect(page.locator('#device-sync-start-detail')).toHaveText('합치지 않고 이 기기의 동기화하는 자료를 서버에 있는 것으로 바꿉니다. 바꾸기 전에 이 기기를 로컬 백업합니다.');
  await answerDialogs(page, 'cancel');
  await button(page, '서버 자료로 시작').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  const question = (await dialogMessages(page))[0];
  expect(question).toContain(`이 기기의 자료를 ${ORIGIN}에 있는 것으로 바꾸고 기기 동기화를 켭니다.`);
  expect(question).toContain('바뀌는 것: 이 기기의 계획·할 일·노트·공지 상태(읽음·저장·관심 표시·휴지통)·직접 넣은 관심사·사이버캠퍼스 과제 목록·열람실 설정·앱 설정. 이 기기에만 있거나 서버와 다른 항목 5개는 이 기기에서 사라집니다.');
  expect(question).toContain('남는 것: 바꾸기 전에 이 기기 전체를 로컬 백업으로 저장합니다. 설정 › 데이터 및 정보의 복원에서 그 파일을 고르면 바꾸기 전으로 돌아갈 수 있습니다.');
  expect(await callCount(page, 'device_sync_start_from_server')).toBe(0);
  await expect(badge(page)).toHaveText('꺼짐');

  await answerDialogs(page, 'ok');
  await button(page, '서버 자료로 시작').click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText(/^서버 자료로 시작했습니다\. 바꾸기 전의 자료는 /);
  await expect(feedback(page)).toHaveText(BACKUP('start-from-server'));
  await expect(button(page, '지금 동기화')).toBeFocused();
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
});

test('after a restore, 고르기 shows each choice with what it changes and keeps, and 취소 changes nothing', async ({ page }) => {
  // The fixture's rounds keep its own clock: on it, a Rhythm 계정's last round is never over five minutes
  // old, so no 끊김 line shows beside the choices' (runner.rs `disconnected`).
  await page.clock.install({ time: new Date('2026-11-24T01:00:00.000Z') });
  await open(page, { state: 'choose' });
  await expect(badge(page)).toHaveText('고르기 필요');
  await expect(page.locator('#device-sync-choose-detail')).toHaveText('이 기기를 서버에 맞추거나 복원한 자료를 서버에 올립니다. 고르기 전에 무엇이 바뀌고 무엇이 남는지 보여 줍니다.');
  await button(page, '고르기').click();
  await expect(dialog(page)).toBeVisible();
  await expect(dialog(page).getByRole('heading', { level: 2, name: '기기 동기화 이어 가기', exact: true })).toBeFocused();
  await expect(dialog(page)).toHaveAccessibleDescription(/^이 기기에 백업을 복원해 기기 동기화를 멈췄습니다\. 고를 때까지 이 기기는 서버에서 받지도, 서버로 올리지도 않습니다\./);

  const match = option(page, '이 기기를 서버에 맞추기');
  await expect(match.locator('dt')).toHaveText(['바뀌는 것', '남는 것']);
  await expect(match.locator('dd').first().locator('li')).toHaveText([
    '이 기기의 계획·할 일·노트·공지 상태(읽음·저장·관심 표시·휴지통)·직접 넣은 관심사·사이버캠퍼스 과제 목록·열람실 설정·앱 설정을 서버에 있는 그대로 바꿉니다.',
    '복원한 자료 가운데 서버에 없거나 서버와 다른 것은 이 기기에서 사라집니다.',
  ]);
  await expect(match.locator('dd').nth(1)).toContainText('바꾸기 전에 이 기기 전체를 로컬 백업으로 저장합니다.');
  await expect(match.locator('dd').nth(1)).toContainText('서버와 다른 기기의 자료는 바뀌지 않습니다.');
  const upload = option(page, '복원한 자료를 서버에 올리기');
  await expect(upload.locator('dd').first().locator('li')).toHaveText([
    '복원한 자료가 서버의 같은 항목을 덮고, 다른 기기도 다음 동기화 때 그 값을 받습니다.',
    '다른 기기에서 지운 항목도 이 기기에 있으면 다시 살아납니다.',
    '서버에만 있는 항목은 이 기기에도 더해집니다.',
  ]);
  await expect(upload.locator('dd').nth(1)).toContainText('올리기 전에 서버가 지금 가진 자료를 서버의 백업으로 저장합니다.');

  // 취소 and Escape close it with nothing chosen: sync keeps waiting.
  await dialog(page).getByRole('button', { name: '취소', exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(button(page, '고르기')).toBeFocused();
  await button(page, '고르기').click();
  await expect(dialog(page)).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog(page)).toHaveCount(0);
  expect(await calls(page)).not.toContain('device_sync_match_server');
  expect(await calls(page)).not.toContain('device_sync_upload_restored');
  expect((await deviceSyncState(page)).state).toBe('choose');

  // 이 기기를 서버에 맞추기: a local backup first, then sync is on.
  await button(page, '고르기').click();
  await match.getByRole('button', { name: '이 기기를 서버에 맞추기', exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText(/^이 기기를 서버에 맞추기를 마쳤습니다\. /);
  await expect(feedback(page)).toHaveText(BACKUP('match-server'));
  await expect(button(page, '지금 동기화')).toBeFocused();
  await expect(line(page)).toHaveCount(0);
  expect(await calls(page)).not.toContain('device_sync_upload_restored');
});

test('복원한 자료를 서버에 올리기 has the server back up first; after the server\'s restore the choice speaks of this device', async ({ page }) => {
  await open(page, { state: 'choose', pending: 0 });
  await button(page, '고르기').click();
  await option(page, '복원한 자료를 서버에 올리기').getByRole('button', { name: '복원한 자료를 서버에 올리기', exact: true }).click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText('복원한 자료를 서버에 올리기를 마쳤습니다.');
  const after = await deviceSyncState(page);
  expect(after.serverBackups).toBe(1);
  // No local backup: this device's values stay as restored.
  expect(after.localBackup).toBeNull();

  // The server went back to a backup: the same two choices, about this device's records.
  await changeDeviceSync(page, { state: 'choose', chooseReason: 'server_restored' });
  await expect(page.locator('#device-sync-message')).toHaveText('서버를 백업으로 되돌려 동기화를 멈췄습니다. 이 기기를 서버에 맞출지, 이 기기의 자료를 서버에 올릴지 골라 주세요.');
  await expect(page.locator('#device-sync-choose-detail')).toContainText('이 기기를 서버에 맞추거나 이 기기의 자료를 서버에 올립니다.');
  await button(page, '고르기').click();
  await expect(dialog(page)).toHaveAccessibleDescription(/^서버를 백업으로 되돌려 기기 동기화를 멈췄습니다\./);
  await expect(option(page, '이 기기를 서버에 맞추기').locator('dd').first()).toContainText('서버에 없거나 서버와 다른 이 기기의 자료는 이 기기에서 사라집니다.');
  const mine = option(page, '이 기기의 자료를 서버에 올리기');
  await expect(mine.locator('dd').first()).toContainText('이 기기의 자료가 되돌린 서버의 같은 항목을 덮고, 다른 기기도 다음 동기화 때 그 값을 받습니다.');
  await mine.getByRole('button', { name: '이 기기의 자료를 서버에 올리기', exact: true }).click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText('이 기기의 자료를 서버에 올리기를 마쳤습니다.');
  expect((await deviceSyncState(page)).serverBackups).toBe(2);
});

test('멈춤 offers only 서버에 맞추기, a refusal keeps the dialog with its reason, and a moved state closes it', async ({ page }) => {
  await open(page, { state: 'stopped' });
  await expect(badge(page)).toHaveText('멈춤');
  await expect(page.locator('#device-sync-choose-detail')).toHaveText('이 기기의 동기화하는 자료를 서버에 있는 것으로 바꿉니다. 바꾸기 전에 이 기기를 로컬 백업합니다.');
  await button(page, '서버에 맞추기').click();
  await expect(dialog(page)).toHaveAccessibleDescription(/^이 기기의 자료와 서버의 자료를 합칠 수 없어 기기 동기화를 멈췄습니다\. 이 기기를 서버에 맞추면 이어집니다\./);
  await expect(dialog(page).getByRole('region')).toHaveCount(1);
  await expect(dialog(page).getByRole('button', { name: /서버에 올리기$/ })).toHaveCount(0);

  // The local backup failed: nothing changed, the dialog stays with why.
  await failDeviceSyncNext(page, 'device_sync_match_server', { code: 'backup', message: '로컬 백업을 만들지 못해 아무것도 바꾸지 않았습니다. 디스크 공간이 부족합니다.', issues: [] });
  const match = dialog(page).getByRole('button', { name: '이 기기를 서버에 맞추기', exact: true });
  await match.click();
  await expect(dialog(page).getByRole('alert')).toHaveText('로컬 백업을 만들지 못해 아무것도 바꾸지 않았습니다. 디스크 공간이 부족합니다.');
  await expect(dialog(page)).toBeVisible();
  expect((await deviceSyncState(page)).state).toBe('stopped');

  // The state moved meanwhile: the dialog closes and the pane says why.
  await failDeviceSyncNext(page, 'device_sync_match_server', { code: 'wrong_state', message: '그사이 기기 동기화 설정이 바뀌었습니다. 다시 시도해 주세요.', issues: [] });
  await match.click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(alert(page)).toHaveText('그사이 기기 동기화 설정이 바뀌었습니다. 다시 시도해 주세요.');

  await button(page, '서버에 맞추기').click();
  await dialog(page).getByRole('button', { name: '이 기기를 서버에 맞추기', exact: true }).click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(feedback(page)).toHaveText(BACKUP('match-server'));
});

test('서버와 같은지 확인 runs a round first and says the two are the same', async ({ page }) => {
  await open(page, { state: 'on', pending: 2, lastSuccessAt: '2026-11-24T00:30:00.000Z' });
  await button(page, '서버와 같은지 확인').click();
  const result = page.locator('#device-sync-check-result');
  await expect(result).toHaveText('이 기기와 서버의 자료가 같습니다. 동기화하는 항목 12개.');
  await expect(result).not.toHaveClass(/error-text/);
  await expect(button(page, '이 기기를 서버에 맞추기')).toHaveCount(0);
  // The round went first: what was waiting went up, so the two could be compared.
  expect((await deviceSyncState(page)).pending).toBe(0);
  expect((await calls(page)).filter((command) => command !== 'device_sync_status' && command !== 'device_sync_conflicts')).toEqual(['device_sync_check']);
});

test('while paused with changes waiting, 서버와 같은지 확인 says it could not compare yet', async ({ page }) => {
  await open(page, { state: 'paused', pending: 3 });
  await button(page, '서버와 같은지 확인').click();
  await expect(page.locator('#device-sync-check-result')).toHaveText('아직 서버에 올리지 않은 변경 3개가 있어 비교하지 않았습니다. 다시 켜서 맞춘 뒤 다시 확인해 주세요.');
  await expect(button(page, '이 기기를 서버에 맞추기')).toHaveCount(0);
  // The check leaves with the state that allowed it.
  await changeDeviceSync(page, { state: 'choose' });
  await expect(page.locator('#device-sync-check-result')).toHaveCount(0);
  await expect(button(page, '서버와 같은지 확인')).toHaveCount(0);
});

test('a device that differs from the server is offered 이 기기를 서버에 맞추기, with what it changes and keeps', async ({ page }) => {
  await open(page, { state: 'on', check: { result: 'different', local_records: 11, server_records: 12 } });
  await button(page, '서버와 같은지 확인').click();
  const result = page.locator('#device-sync-check-result');
  await expect(result).toHaveText('이 기기와 서버의 자료가 다릅니다. 보낼 것과 받을 것을 모두 맞춘 뒤에도 다르니, 이 기기를 서버에 맞추면 같아집니다. 이 기기 11개 · 서버 12개.');
  await expect(result).toHaveClass(/error-text/);

  // 취소 changes nothing and gives focus back.
  const match = button(page, '이 기기를 서버에 맞추기');
  await match.click();
  await expect(dialog(page)).toHaveAccessibleDescription(/^이 기기와 서버의 자료가 다릅니다./);
  await expect(dialog(page).getByRole('region')).toHaveCount(1);
  await expect(option(page, '이 기기를 서버에 맞추기')).toContainText('서버에 없거나 서버와 다른 이 기기의 자료는 이 기기에서 사라집니다.');
  await expect(option(page, '이 기기를 서버에 맞추기')).toContainText('바꾸기 전에 이 기기 전체를 로컬 백업으로 저장합니다.');
  await dialog(page).getByRole('button', { name: '취소', exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(match).toBeFocused();
  expect(await calls(page)).not.toContain('device_sync_match_server');

  // The choice backs up first, matches and leaves the old answer behind.
  await match.click();
  await dialog(page).getByRole('button', { name: '이 기기를 서버에 맞추기', exact: true }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(feedback(page)).toHaveText(BACKUP('match-server'));
  await expect(result).toHaveCount(0);
  await expect(badge(page)).toHaveText('켜짐');
});

test('멈춤 after the server would not take this device\'s changes says why, in the pane and the dialog', async ({ page }) => {
  await open(page, { state: 'stopped', problem: 'too_large' });
  await expect(badge(page)).toHaveText('멈춤');
  await expect(page.locator('#device-sync-message')).toHaveText('올릴 변경 가운데 서버가 받을 수 있는 크기를 넘는 것이 있어 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다.');
  await button(page, '서버에 맞추기').click();
  await expect(dialog(page)).toHaveAccessibleDescription(/^올릴 변경 가운데 서버가 받을 수 있는 크기를 넘는 것이 있어 기기 동기화를 멈췄습니다\. 이 기기를 서버에 맞추면 이어집니다\./);
  await dialog(page).getByRole('button', { name: '이 기기를 서버에 맞추기', exact: true }).click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(page.locator('#device-sync-message')).toHaveCount(0);
});

test('멈춤 after the server refused the form of this device\'s changes says so', async ({ page }) => {
  await open(page, { state: 'stopped', problem: 'server' });
  await expect(page.locator('#device-sync-message')).toHaveText('서버가 이 기기의 변경을 받지 않아 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다.');
  await button(page, '서버에 맞추기').click();
  await expect(dialog(page)).toHaveAccessibleDescription(/^서버가 이 기기의 변경을 받지 않아 기기 동기화를 멈췄습니다\. 이 기기를 서버에 맞추면 이어집니다\./);
});

test('업데이트 필요 shows in the sidebar and points to the update', async ({ page }) => {
  await open(page, { state: 'upgrade' });
  await expect(line(page)).toHaveText('기기 동기화 · 업데이트 필요');
  await expect(badge(page)).toHaveText('업데이트 필요');
  await expect(page.locator('#device-sync-message')).toHaveText('앱을 업데이트해야 동기화가 이어집니다.');
  await expect(button(page, '지금 동기화')).toHaveCount(0);
  await expect(button(page, '고르기')).toHaveCount(0);
  await button(page, '업데이트 보기').click();
  await expect(page.getByRole('heading', { level: 2, name: '데이터 및 정보', exact: true })).toBeVisible();
  await expect(page.locator('#about-title')).toBeFocused();
});

test('the sidebar line shows only while sync needs the person and opens 설정 › 기기 동기화', async ({ page }) => {
  // On the fixture's clock (above): a 끊김 line is device-sync-account.spec.ts's.
  await page.clock.install({ time: new Date('2026-11-24T01:00:00.000Z') });
  await start(page, { state: 'on' });
  await expect(sidebar(page).getByRole('button', { name: '설정', exact: true })).toBeVisible();
  await expect(line(page)).toHaveCount(0);
  // A pause and a device offline mend themselves: no line.
  await changeDeviceSync(page, { state: 'paused' });
  await expect(line(page)).toHaveCount(0);
  await changeDeviceSync(page, { state: 'on', problem: 'offline' });
  await expect(line(page)).toHaveCount(0);
  for (const [changes, label] of [
    [{ state: 'on', problem: 'unauthorized' }, '기기 동기화 · 확인 필요'],
    [{ state: 'revoked', problem: null }, '기기 동기화 · 폐기됨'],
    [{ state: 'stopped' }, '기기 동기화 · 멈춤'],
    [{ state: 'choose' }, '기기 동기화 · 고르기 필요'],
  ] as const) {
    await changeDeviceSync(page, changes);
    await expect(line(page)).toHaveText(label);
    await expect(line(page)).toHaveAccessibleName(label);
  }
  await line(page).click();
  await expect(page.getByRole('heading', { level: 2, name: '기기 동기화', exact: true })).toBeVisible();
  await expect(badge(page)).toHaveText('고르기 필요');
  await expect(line(page)).toHaveAttribute('aria-current', 'page');
  // The choice made, the line goes.
  await button(page, '고르기').click();
  await dialog(page).getByRole('button', { name: '이 기기를 서버에 맞추기', exact: true }).click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(line(page)).toHaveCount(0);
});

test('with sync off the window reads only this device\'s status and shows no line', async ({ page }) => {
  await start(page);
  await expect(sidebar(page).getByRole('button', { name: '설정', exact: true })).toBeVisible();
  await expect.poll(() => calls(page)).toEqual(['device_sync_status']);
  await expect(line(page)).toHaveCount(0);
});

test('device-sync://changed reads the open screens and the settings again', async ({ page }) => {
  const id = '01937000-0000-7000-8000-00000000a001';
  const report = cybercampusTask({ title: '실습 과제 2', course_key: 'A1', category: 'report', item_id: '7', due_at: '2026-11-30T23:59' });
  await mockDesktop(page, { count: 3, sourceList: [{ id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, family: 'cybercampus' }],
    cybercampusId: '20990001', cybercampusTasks: [report], extensions: { planner: true } });
  await mockPlanner(page, { tasks: [plannerTask({ id, title: '보고서 쓰기' })], notes: [plannerNote({ id: '01937000-0000-7000-8000-00000000b001', title: '시험 범위', body_md: '1–5장' })] });
  await mockDeviceSync(page, { state: 'on' });
  await page.goto('/');

  // 할 일: another device renamed a task and read a notice; the sidebar's counts follow too.
  await navigate(page, '할 일');
  await expect(page.locator('.task-title')).toHaveText(['보고서 쓰기']);
  await expect(page.locator('#nav-count-inbox')).toHaveText('읽지 않은 공지 3개');
  await changePlannerTask(page, id, { title: '기말 보고서 쓰기' });
  await page.evaluate(() => { (window as any).__fixture.entries[0].is_read = true; });
  await emitDeviceSyncChanged(page, { written: 2 });
  await expect(page.locator('.task-title')).toHaveText(['기말 보고서 쓰기']);
  await expect(page.locator('#nav-count-inbox')).toHaveText('읽지 않은 공지 2개');

  // 노트: another device renamed a note.
  await navigate(page, '노트');
  await expect(page.locator('.note-list .note-item-title')).toHaveText(['시험 범위']);
  await changePlannerNote(page, '01937000-0000-7000-8000-00000000b001', { title: '기말 시험 범위' });
  await emitDeviceSyncChanged(page);
  await expect(page.locator('.note-list .note-item-title')).toHaveText(['기말 시험 범위']);

  // 과제·마감: another device's Cybercampus sync brought a task.
  await navigate(page, '과제·마감');
  const due = page.getByRole('list', { name: '해야 할 일', exact: true }).locator(':scope > li');
  await expect(due).toHaveCount(1);
  await expect(due.first()).toContainText('실습 과제 2');
  await page.evaluate(() => (window as any).__fixture.options.cybercampusTasks.push({ ...(window as any).__fixture.options.cybercampusTasks[0], item_id: '8', title: '퀴즈 3' }));
  await emitDeviceSyncChanged(page);
  await expect(due).toHaveCount(2);
  await expect(due.nth(1)).toContainText('퀴즈 3');

  // 받은 소식: another device read one more notice; the list asks again and the count follows.
  await navigate(page, '받은 소식');
  await expect(page.locator('#nav-count-inbox')).toHaveText('읽지 않은 공지 2개');
  const queries = await callCount(page, 'archive_query');
  await page.evaluate(() => { (window as any).__fixture.entries[1].is_read = true; });
  await emitDeviceSyncChanged(page);
  await expect(page.locator('#nav-count-inbox')).toHaveText('읽지 않은 공지 1개');
  await expect.poll(() => callCount(page, 'archive_query')).toBeGreaterThan(queries);

  // The settings: another device chose the dark theme.
  await page.evaluate(() => (window as any).__fixture.emitTheme('dark'));
  await emitDeviceSyncChanged(page);
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '일반', exact: true }).click();
  await expect(page.getByRole('group', { name: '화면 테마', exact: true }).getByRole('button', { name: '다크', exact: true })).toHaveAttribute('aria-pressed', 'true');
});

test('a device logged in again after the server went back waits in 고르기 and says why (DECISIONS D70)', async ({ page }) => {
  await open(page, { accounts: [syncAccount()], pairRejoins: true });
  await page.getByLabel('아이디', { exact: true }).fill('minji');
  await page.getByLabel('비밀번호', { exact: true }).fill(ACCOUNT_PASSWORD);
  await page.getByLabel('기기 이름', { exact: true }).fill('연구실 노트북');
  await button(page, '로그인').click();
  await expect(badge(page)).toHaveText('고르기 필요');
  await expect(feedback(page)).toHaveText('로그인했습니다. 로그아웃한 사이 서버를 백업으로 되돌려, 이어 갈 방법을 골라야 합니다.');
  await expect(page.locator('#device-sync-message')).toHaveText('로그아웃한 사이 서버를 백업으로 되돌려, 로그아웃하기 전에 맞춘 상태에서 이어 합칠 수 없습니다. 이 기기를 서버에 맞출지, 이 기기의 자료를 서버에 올릴지 골라 주세요.');
  await expect(page.locator('#device-sync-choose-detail')).toContainText('이 기기를 서버에 맞추거나 이 기기의 자료를 서버에 올립니다.');
  await expect(button(page, '고르기')).toBeFocused();
  await expect(button(page, '합치기')).toHaveCount(0);

  await button(page, '고르기').click();
  await expect(dialog(page)).toHaveAccessibleDescription(/^이 기기가 로그아웃한 사이 서버를 백업으로 되돌려, 로그아웃하기 전에 맞춘 상태에서 이어 합칠 수 없습니다\. 고를 때까지 이 기기는 서버에서 받지도, 서버로 올리지도 않습니다\./);
  await expect(option(page, '이 기기를 서버에 맞추기').locator('dd').first()).toContainText('서버에 없거나 서버와 다른 이 기기의 자료는 이 기기에서 사라집니다.');
  const mine = option(page, '이 기기의 자료를 서버에 올리기');
  await expect(mine.locator('dd').first()).toContainText('이 기기의 자료가 되돌린 서버의 같은 항목을 덮고, 다른 기기도 다음 동기화 때 그 값을 받습니다.');
  await expect(mine.locator('dd').first()).toContainText('서버에만 있는 항목은 이 기기에도 더해집니다.');
  await expect(option(page, '복원한 자료를 서버에 올리기')).toHaveCount(0);
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
  await mine.getByRole('button', { name: '이 기기의 자료를 서버에 올리기', exact: true }).click();
  await expect(badge(page)).toHaveText('켜짐');
});

test('합치기 says first when the server went back to a backup since this device\'s base, and goes on to 고르기 (DECISIONS D70)', async ({ page }) => {
  await open(page, { state: 'off', paired: true, preview: { waits_for_choice: true } });
  await answerDialogs(page, 'cancel');
  await button(page, '합치기').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toBe([
    `이 기기가 마지막으로 맞춘 뒤 ${ORIGIN}의 서버를 백업으로 되돌려, 그때의 상태에서 이어 합칠 수 없습니다.`,
    '합치는 대신 이 기기를 로컬 백업한 뒤 고르기로 넘어갑니다: 이 기기를 서버에 맞추거나 이 기기의 자료를 서버에 올릴 수 있습니다. 계속할까요?',
  ].join('\n\n'));
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
  expect((await deviceSyncState(page)).state).toBe('off');

  await answerDialogs(page, 'ok');
  await button(page, '합치기').click();
  await expect(dialog(page)).toBeVisible();
  await expect(dialog(page)).toHaveAccessibleDescription(/^서버를 백업으로 되돌려 기기 동기화를 멈췄습니다\./);
  await expect(badge(page)).toHaveText('고르기 필요');
  await expect(feedback(page)).toHaveText(/^서버를 백업으로 되돌려 합치지 않았습니다\. 이어 갈 방법을 골라 주세요\./);
  await expect(feedback(page)).toHaveText(BACKUP('merge'));
  await dialog(page).getByRole('button', { name: '취소', exact: true }).click();
  await expect(button(page, '고르기')).toBeFocused();
  expect((await deviceSyncState(page)).state).toBe('choose');
});
