import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, dialogMessages, mockDesktop, type FixtureOptions } from './fixture';
import { mockBackButton } from './phone-fixture';
import { androidText, mockAndroid, type AndroidFixtureOptions } from './android-fixture';
import { shot } from './sheet-fixture';
import { smallControls, smallText, wide } from './phone-measure';

// Files in and out of the phone app (PHASE6-PLAN §2.6, DECISIONS D62, D73, D74, task C29) over mocked
// IPC with the Android backend's answers (android-fixture.ts): a backup is made in the app's cache
// and Android's document picker saves it where the person picks, a backup to restore is picked and
// copied into the cache before it is checked, the data a restore replaced shows its size and when
// it goes and can go now, 앱 업데이트 asks for a backup before uninstalling, and .ics goes the same
// way as a backup. No file dialog of the desktop is opened. The real pickers are checked on the
// emulator and the phone (Z6). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const pane = (page: Page) => page.locator('.settings-pane');
const backup = (page: Page) => page.locator('#data-backup');
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const commands = (page: Page) => page.evaluate(() => (window as any).__fixture.calls.map((call: any) => call.command as string));
// A restore made 2026-11-22 09:00 KST, left for a week.
const restoredAt = String(Date.parse('2026-11-22T09:00:00+09:00') / 1000);
const previous = { folders: 1, bytes: 3_000_000, restored_at: restoredAt, removed_after: String(Number(restoredAt) + 7 * 86_400) };

async function open(page: Page, android: AndroidFixtureOptions = {}, options: FixtureOptions = {}) {
  await mockDesktop(page, { count: 2, ...options });
  await mockBackButton(page);
  await mockAndroid(page, android);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
}

async function openData(page: Page) {
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '데이터 및 정보', exact: true }).click();
  await expect(title(page)).toHaveText('데이터 및 정보');
  await expect(backup(page).getByRole('button', { name: '백업 파일 저장' })).toBeEnabled();
}

test('a backup is made in the app\'s cache and saved where the person picks', async ({ page }) => {
  await open(page);
  await openData(page);
  await backup(page).getByRole('button', { name: '백업 파일 저장' }).click();
  await expect(backup(page).getByRole('status')).toHaveText('백업을 ‘Rhythm-2026-11-24.rhythm-backup’ 파일로 저장했습니다. 공지 12건, 첨부 자료 3개를 담았습니다.');
  const [target] = await calls(page, 'files_export_target');
  expect(target).toEqual({ name: 'Rhythm-2026-11-24.rhythm-backup' });
  const [made] = await calls(page, 'backup_create');
  expect(made.destination).toMatch(/\/cache\/rhythm-files\/export\/\d+\/Rhythm-2026-11-24\.rhythm-backup$/);
  expect(made.operationId).toEqual(expect.any(String));
  expect(await calls(page, 'files_export')).toEqual([{ path: made.destination }]);
  // The desktop's save dialog is not the phone's way.
  expect(await commands(page)).not.toContain('plugin:dialog|save');
  await shot(page, 'backup-saved');
});

test('backing out of the picker saves nothing and says so', async ({ page }) => {
  await open(page, { picker: { saveAs: null } });
  await openData(page);
  await backup(page).getByRole('button', { name: '백업 파일 저장' }).click();
  await expect(backup(page).getByRole('status')).toHaveText('저장할 곳을 고르지 않아 백업을 저장하지 않았습니다. 만든 파일은 지웠습니다.');
  expect(await callCount(page, 'files_export')).toBe(1);
  await expect(backup(page).getByRole('button', { name: '백업 파일 저장' })).toBeEnabled();
});

test('a picker that is already open refuses, and nothing is made', async ({ page }) => {
  await open(page, { picker: { fail: { files_export_target: '다른 파일 고르기가 열려 있습니다. 그 창을 닫은 뒤 다시 시도해 주세요.' } } });
  await openData(page);
  await backup(page).getByRole('button', { name: '백업 파일 저장' }).click();
  await expect(backup(page).getByRole('alert')).toHaveText('다른 파일 고르기가 열려 있습니다. 그 창을 닫은 뒤 다시 시도해 주세요.');
  expect(await callCount(page, 'backup_create')).toBe(0);
});

test('a backup to restore is picked, copied in and checked, and the restore says what the phone keeps', async ({ page }) => {
  await open(page, { picker: { pick: { name: '내 백업.rhythm-backup', bytes: 2_621_440 } } });
  await openData(page);
  await backup(page).getByRole('button', { name: '백업 파일 선택' }).click();
  expect(await calls(page, 'files_import')).toEqual([{ kind: 'backup' }]);
  const preview = backup(page).locator('.settings-row.stacked').filter({ hasText: '복원할 백업 확인' });
  await expect(preview).toContainText('내 백업.rhythm-backup · 2.5 MB');
  await expect(preview).toContainText('공지 12건 · 첨부 자료 3개');
  const [inspected] = await calls(page, 'backup_inspect');
  expect(inspected.source).toMatch(/\/cache\/rhythm-files\/import\/1\/내 백업\.rhythm-backup$/);
  expect(await commands(page)).not.toContain('plugin:dialog|open');
  await shot(page, 'backup-picked');

  // Cancelled: nothing restored.
  await preview.getByRole('button', { name: '이 백업으로 복원' }).click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  const [question] = await dialogMessages(page);
  expect(question).toContain('바꾸기 전 자료는 이 휴대폰에 7일 동안 남았다가 지워지고, 되돌리는 화면은 없습니다.');
  expect(question).toContain('지금 자료가 필요하면 먼저 백업 파일을 만들어 두세요.');
  expect(question).not.toContain('복구용으로 보관합니다');
  expect(await callCount(page, 'backup_restore')).toBe(0);
  // Confirmed: the copy in the cache is restored.
  await answerDialogs(page, 'ok');
  await preview.getByRole('button', { name: '이 백업으로 복원' }).click();
  await expect(backup(page).getByRole('status').last()).toHaveText('복원을 준비했습니다. Rhythm을 종료합니다. 다시 열면 복원이 마무리됩니다.');
  const [restored] = await calls(page, 'backup_restore');
  expect(restored).toMatchObject({ source: inspected.source, confirmed: true });
});

test('closing the picker leaves nothing chosen', async ({ page }) => {
  await open(page, { picker: { pick: null } });
  await openData(page);
  await backup(page).getByRole('button', { name: '백업 파일 선택' }).click();
  await expect.poll(() => callCount(page, 'files_import')).toBe(1);
  await expect(backup(page).getByRole('button', { name: '백업 파일 선택' })).toBeEnabled();
  expect(await callCount(page, 'backup_inspect')).toBe(0);
  await expect(backup(page).getByText('복원할 백업 확인')).toHaveCount(0);
  await expect(backup(page).getByRole('alert')).toHaveCount(0);
});

test('without the document picker the backup buttons stay off and say why', async ({ page }) => {
  await open(page, { picker: { available: false } });
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '데이터 및 정보', exact: true }).click();
  await expect(page.locator('#backup-picker')).toHaveText(androidText.picker);
  await expect(backup(page).getByRole('button', { name: '백업 파일 저장' })).toBeDisabled();
  await expect(backup(page).getByRole('button', { name: '백업 파일 선택' })).toBeDisabled();
});

test('what a restore left shows its size and when it goes, and goes now after a confirmation', async ({ page }) => {
  await open(page, { previous });
  await openData(page);
  const row = page.locator('#restore-previous');
  await expect(row).toContainText('복원하기 전 자료');
  await expect(row).toContainText('2.9 MB · 2026. 11. 22. 오전 9:00에 복원');
  await expect(row).toContainText('7일 뒤 지워짐 · 2026. 11. 29. 오전 9:00 이후 앱을 열 때');
  expect(await wide(page)).toBeLessThanOrEqual(0);
  expect(await smallControls(pane(page))).toEqual([]);
  expect(await smallText(pane(page))).toEqual([]);
  await shot(page, 'backup-previous');
  // Asked first; cancelled, it stays.
  const remove = row.getByRole('button', { name: '지금 지우기' });
  await remove.click();
  await expect.poll(() => dialogMessages(page)).toEqual(['복원하기 전 자료 2.9 MB를 지금 지울까요? 지운 자료는 되살릴 수 없습니다. 지금 쓰는 Rhythm 자료는 그대로 남습니다.']);
  expect(await callCount(page, 'backup_remove_previous_data')).toBe(0);
  await expect(row).toBeVisible();
  await answerDialogs(page, 'ok');
  await remove.click();
  await expect(row).toHaveCount(0);
  await expect(backup(page).getByRole('status')).toHaveText('복원하기 전 자료를 지웠습니다.');
  expect(await callCount(page, 'backup_remove_previous_data')).toBe(1);
});

test('the times of what a restore left follow the 24-hour setting', async ({ page }) => {
  await open(page, { previous }, { clockFormat: '24h' });
  await openData(page);
  await expect(page.locator('#restore-previous')).toContainText('2026. 11. 22. 09:00에 복원');
  await expect(page.locator('#restore-previous')).toContainText('2026. 11. 29. 09:00 이후 앱을 열 때');
});

test('removing what a restore left is refused while a restore waits, and the row stays', async ({ page }) => {
  await open(page, { previous, picker: { fail: { backup_remove_previous_data: '복원을 마무리하기 전에는 이전 자료를 지울 수 없습니다. 앱을 다시 연 뒤 시도해 주세요.' } } });
  await openData(page);
  await answerDialogs(page, 'ok');
  await page.locator('#restore-previous').getByRole('button', { name: '지금 지우기' }).click();
  await expect(backup(page).getByRole('alert')).toHaveText('복원을 마무리하기 전에는 이전 자료를 지울 수 없습니다. 앱을 다시 연 뒤 시도해 주세요.');
  await expect(page.locator('#restore-previous')).toBeVisible();
});

test('no row when no restore left anything', async ({ page }) => {
  await open(page);
  await openData(page);
  expect(await callCount(page, 'backup_previous_data')).toBe(1);
  await expect(page.locator('#restore-previous')).toHaveCount(0);
});

test('앱 업데이트 asks for a backup or device sync before the app is uninstalled', async ({ page }) => {
  await open(page);
  await openData(page);
  await pane(page).getByText('설치 방법', { exact: true }).click();
  await expect(pane(page).locator('.manual-update-steps .footnote')).toHaveText('앱을 지우면 이 휴대폰의 자료와 저장한 로그인 정보가 함께 지워지고 Android 백업에도 남지 않습니다. 지우기 전에 위의 백업 및 복원에서 백업 파일을 만들어 두거나 기기 동기화를 켜 두세요. 다시 설치한 뒤 그 백업에서 복원하거나 Rhythm 계정에 다시 로그인해 자료를 받을 수 있습니다. 로그인 정보는 다시 넣어야 합니다.');
  // The pane says where a backup goes on the phone.
  await backup(page).getByRole('button', { name: '백업 및 복원 설명' }).click();
  await expect(page.locator('.popover:popover-open')).toContainText('Android의 문서 창에서 고른 곳에 저장합니다.');
});

test('the restore\'s banner on the phone says the replaced data goes after a week', async ({ page }) => {
  await open(page, {}, { restoreOutcome: { documents: 12, resources: 3, unavailable_resources: 0, models_needing_reinstall: 0 } });
  await expect(page.getByRole('status').filter({ hasText: '백업 복원을 마쳤습니다' })).toContainText('바꾸기 전 자료는 이 휴대폰에 7일 동안 남았다가 지워집니다. 설정 → 데이터 및 정보에서 바로 지울 수 있습니다.');
  await expect(page.getByText('데이터 폴더에 복구용으로 보관되어 있습니다')).toHaveCount(0);
  // Its 닫기 is a thumb's size (Z6 measured it 34×28 px in the real WebView).
  const close = (await page.getByRole('status').filter({ hasText: '백업 복원을 마쳤습니다' }).getByRole('button', { name: '닫기', exact: true }).boundingBox())!;
  expect(close.width).toBeGreaterThanOrEqual(43.5);
  expect(close.height).toBeGreaterThanOrEqual(43.5);
});

test('.ics 내보내기 on the phone is written in the cache and saved where the person picks', async ({ page }) => {
  await open(page, {}, { calendarTodos: [{ id: 1, day: '2026-11-26', time: null, title: '보고서 제출', memo: '', done: false, reminder: null, source: null } as any] });
  await tabs(page).getByRole('button', { name: '캘린더', exact: true }).click();
  await expect(title(page)).toHaveText('캘린더');
  await page.getByRole('button', { name: '내보내기', exact: true }).click();
  await expect(page.locator('.calendar-feedback')).toHaveText('할 일 1개를 ‘Rhythm-calendar.ics’ 파일로 저장했습니다. 저장한 파일은 Rhythm이 관리하지 않으니, 바뀐 일정은 다시 내보내 주세요.');
  const [target] = await calls(page, 'files_export_target');
  expect(target).toEqual({ name: 'Rhythm-calendar.ics' });
  const [exported] = await calls(page, 'calendar_export');
  expect(exported.destination).toMatch(/\/cache\/rhythm-files\/export\/\d+\/Rhythm-calendar\.ics$/);
  expect(await calls(page, 'files_export')).toEqual([{ path: exported.destination }]);
  expect(await commands(page)).not.toContain('plugin:dialog|save');
});

test('.ics with nothing to export says so and saves nothing', async ({ page }) => {
  await open(page);
  await tabs(page).getByRole('button', { name: '캘린더', exact: true }).click();
  await page.getByRole('button', { name: '내보내기', exact: true }).click();
  await expect(page.getByRole('alert').filter({ hasText: '내보낼 할 일이나 마감이 없습니다.' })).toBeVisible();
  expect(await callCount(page, 'files_export')).toBe(0);
});
