import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop } from './fixture';
import { ACCOUNT_PASSWORD, ACCOUNT_SERVER, changeDeviceSync, deviceSyncState, mockDeviceSync, syncAccount, syncConflict, syncDevice } from './device-sync-fixture';
import { mockPlanner } from './planner-fixture';
import { mockBackButton, pressBack } from './phone-fixture';
import { expectSheet } from './sheet-fixture';

// 설정 › 기기 동기화 on the phone (PHASE6-PLAN §2.1, §2.11, task C28) in Android's WebView, over mocked
// IPC: the phone names itself 'Android 휴대폰' when it logs in, a round runs when the app comes forward
// with the last one over two minutes old, the pane's controls are large enough to tap, and the choice
// after a restore is a full-screen sheet. The real WebView and its visibility events are checked on the
// emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const pane = (page: Page) => page.locator('#device-sync-settings');
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const commands = (page: Page) => page.evaluate(() => (window as any).__fixture.calls.map((call: any) => call.command).filter((command: string) => command.startsWith('device_sync_')));
const small = (page: Page, selector: string, least = 44) => page.locator(selector).evaluateAll((elements, least) => elements
  .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
  .filter(({ box }) => box.width < least - 0.5 || box.height < least - 0.5)
  .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`), least);
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

// Android hides the page when the app goes to the background and shows it when it comes forward.
async function visibility(page: Page, state: 'visible' | 'hidden') {
  await page.evaluate((state) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
    document.dispatchEvent(new Event('visibilitychange'));
  }, state);
}

async function open(page: Page, options: Parameters<typeof mockDeviceSync>[1] = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockDeviceSync(page, options);
  await mockPlanner(page, {});
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
}

async function openPane(page: Page) {
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기' }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목' }).getByRole('button', { name: '기기 동기화', exact: true }).click();
  await expect(title(page)).toHaveText('기기 동기화');
}

test('the phone logs in as Android 휴대폰 unless the person names it otherwise', async ({ page }) => {
  await open(page, { accounts: [syncAccount()] });
  await openPane(page);
  const name = page.getByRole('textbox', { name: '기기 이름' });
  await expect(name).toHaveValue('Android 휴대폰');
  await expect(name).toHaveCSS('font-size', '16px');
  expect(await small(page, '#device-sync-account-form input, .device-sync .group-footer .button')).toEqual([]);
  // Coming forward while sync is off reads the status and nothing else (I1).
  await visibility(page, 'hidden');
  await visibility(page, 'visible');
  await expect.poll(() => commands(page)).not.toContain('device_sync_now');
  expect(new Set(await commands(page))).toEqual(new Set(['device_sync_status']));

  await page.getByRole('textbox', { name: '아이디' }).fill('minji');
  await pane(page).getByLabel('비밀번호', { exact: true }).fill(ACCOUNT_PASSWORD);
  await page.getByRole('button', { name: '로그인', exact: true }).click();
  await expect(pane(page)).toContainText('이 기기의 이름 Android 휴대폰');
  expect(await calls(page, 'device_sync_account_login')).toEqual([{ account: 'minji', password: ACCOUNT_PASSWORD, name: 'Android 휴대폰' }]);
});

test('합치기 asks Android\'s confirmation with what the merge puts in the conflict list', async ({ page }) => {
  // The phone's native dialog says what the desktop's does (lane Z: Z5 saw it on the emulator). The
  // fixture's preview, as a two-way merge logs it: a value of each differing task, and the notice state
  // the server deleted.
  await open(page, { state: 'off', paired: true });
  await openPane(page);
  await answerDialogs(page, 'cancel');
  await pane(page).getByRole('button', { name: '합치기', exact: true }).click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toBe([
    `이 기기의 자료를 ${ACCOUNT_SERVER}의 자료와 합치고 기기 동기화를 켭니다.`,
    '서버에만 있는 항목 4개를 이 기기에 더합니다. 이 기기에만 있는 항목 1개를 서버에 올립니다. 양쪽에서 다른 항목 2개를 합칩니다. 이 기기의 값 2개는 서버의 값에 밀려 충돌 목록에 남고, 거기서 되돌릴 수 있습니다. 서버에서 지운 항목 1개는 이 기기에서도 지웁니다. 지워지는 이 기기의 항목 1개는 충돌 목록에 내용이 남지만 되살리지는 않습니다.',
    '합치기 전에 이 기기 전체를 로컬 백업으로 저장합니다. 계속할까요?',
  ].join('\n\n'));
  expect(await calls(page, 'device_sync_merge')).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

test('coming forward runs a round when sync is on and the last one is over two minutes old', async ({ page }) => {
  await open(page, { state: 'on', lastSuccessAt: '2026-11-24T00:50:00.000Z' });
  await expect(tabs(page)).toBeVisible();
  await expect.poll(() => commands(page)).toContain('device_sync_status');
  // Going to the background runs nothing; coming forward ten minutes after the last round runs one.
  await visibility(page, 'hidden');
  expect(await calls(page, 'device_sync_now')).toEqual([]);
  await visibility(page, 'visible');
  await expect.poll(async () => (await calls(page, 'device_sync_now')).length).toBe(1);

  // Within two minutes of that round nothing more runs; past them, one does.
  const last = Date.parse((await deviceSyncState(page)).lastAttemptAt!);
  await page.clock.setFixedTime(last + 2 * 60_000);
  await visibility(page, 'hidden');
  await visibility(page, 'visible');
  await page.waitForTimeout(300);
  expect(await calls(page, 'device_sync_now')).toHaveLength(1);
  await page.clock.setFixedTime(last + 2 * 60_000 + 1_000);
  await visibility(page, 'hidden');
  await visibility(page, 'visible');
  await expect.poll(async () => (await calls(page, 'device_sync_now')).length).toBe(2);

  // Paused, it waits for the person.
  await changeDeviceSync(page, { state: 'paused' });
  await page.clock.setFixedTime(last + 30 * 60_000);
  await visibility(page, 'hidden');
  await visibility(page, 'visible');
  await page.waitForTimeout(300);
  expect(await calls(page, 'device_sync_now')).toHaveLength(2);
});

test('the pane fits the phone: its controls are 44 px and a row\'s button goes under its words', async ({ page }) => {
  await open(page, { state: 'on', lastSuccessAt: '2026-11-24T00:50:00.000Z', conflicts: [syncConflict(), syncConflict({ id: 2, field: null })], devices: [syncDevice()] });
  await openPane(page);
  await page.getByRole('button', { name: '기기 목록 보기' }).click();
  await expect(page.locator('#device-sync-devices')).toBeVisible();
  expect(await small(page, '.device-sync :is(.button, .text-button)')).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  const conflict = page.locator('#device-sync-conflicts li').first();
  const revert = conflict.getByRole('button', { name: '내 값으로 되돌리기' });
  const words = conflict.locator('.row-label');
  const [button, label] = [(await revert.boundingBox())!, (await words.boundingBox())!];
  expect(button.y).toBeGreaterThanOrEqual(label.y + label.height);
  // The state stays beside its row.
  const state = (await page.locator('#device-sync-state').boundingBox())!;
  expect(state.x).toBeGreaterThan(page.viewportSize()!.width / 2);
});

test('the choice after a restore is the shared full-screen sheet that 닫기 and the back button close unchanged', async ({ page }) => {
  await open(page, { state: 'choose', chooseReason: 'restored' });
  await openPane(page);
  // The system bars' insets, as env() or the Android side gives them.
  await page.evaluate(() => {
    document.documentElement.style.setProperty('--safe-top', '40px');
    document.documentElement.style.setProperty('--safe-bottom', '48px');
  });
  const choose = page.locator('#device-sync-choose');
  await choose.click();
  const sheet = page.getByRole('dialog', { name: '기기 동기화 이어 가기', exact: true });
  // The sheet every dialog is on the phone (app.css .sheet): the whole screen, 닫기 on top as the only one.
  await expectSheet(page, sheet);
  const viewport = page.viewportSize()!;
  // 닫기 in the title bar takes 취소's place; each choice keeps its own full-width button.
  await expect(sheet.getByRole('button', { name: '취소' })).toHaveCount(0);
  const close = sheet.getByRole('button', { name: '닫기', exact: true });
  const heading = (await sheet.getByRole('heading', { level: 2 }).boundingBox())!;
  const closeBox = (await close.boundingBox())!;
  expect(Math.abs(closeBox.y + closeBox.height / 2 - (heading.y + heading.height / 2))).toBeLessThan(4);
  expect(closeBox.y).toBeGreaterThanOrEqual(40);
  // It keeps to the screen at the trailing edge, and the sheet does not scroll sideways.
  expect(closeBox.x + closeBox.width).toBeLessThanOrEqual(viewport.width);
  expect(closeBox.x + closeBox.width).toBeGreaterThan(viewport.width - 16);
  expect(await sheet.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0);
  expect(await small(page, '.device-sync-choice button:visible')).toEqual([]);
  expect(await small(page, '.choice-action .button', 48)).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  // With no footer, the end of the choices scrolls clear of the navigation bar.
  await sheet.locator('.choice-body').evaluate((body) => { body.scrollTop = body.scrollHeight; });
  const last = (await sheet.locator('.choice-action .button').last().boundingBox())!;
  expect(last.y + last.height).toBeLessThanOrEqual(viewport.height - 48);

  expect(await pressBack(page)).toBe('app');
  await expect(sheet).toHaveCount(0);
  await expect(choose).toBeFocused();
  await choose.click();
  await close.click();
  await expect(sheet).toHaveCount(0);
  await expect(choose).toBeFocused();
  expect(await calls(page, 'device_sync_match_server')).toEqual([]);
  expect(await calls(page, 'device_sync_upload_restored')).toEqual([]);
  expect((await deviceSyncState(page)).state).toBe('choose');
});
