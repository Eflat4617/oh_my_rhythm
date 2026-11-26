import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop } from './fixture';
import { mockBackButton, pressBack } from './phone-fixture';
import { mockAndroid, type AndroidFixtureOptions } from './android-fixture';
import { deviceSyncState, emitPushOpened, mockDeviceSync, type DeviceSyncFixtureOptions } from './device-sync-fixture';
import { mockPlanner } from './planner-fixture';
import { mockAssistant, type AssistantFixtureOptions } from './assistant-fixture';
import { smallControls, smallText, wide } from './phone-measure';

// The phone's 서버에서 휴대폰 알림 받기 and its AI 도우미 in a Rhythm 계정 (PHASE8-PLAN §2.5, §2.6, §2.8;
// tasks C35, C36; N5, B38): the switch is off until the person turns it on, asks Android's notification
// permission first, registers with the account's server (which then also follows the pane's sensitivity
// and quiet hours) and unregisters when turned off; a build without push, a phone without Google Play
// services and a server that sends none say why. Without a Rhythm 계정 none of it shows. Only the IPC
// boundary is mocked: nothing reaches Firebase, the server or OpenAI. It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const ACCOUNT: DeviceSyncFixtureOptions = { state: 'on', origin: 'https://rhythm.example.com', account: 'minji' };
const calls = (page: Page, command: string) => page.evaluate((name) => (window as any).__fixture.calls.filter((call: { command: string }) => call.command === name).map((call: { args: unknown }) => call.args), command);
const pane = (page: Page) => page.locator('.settings-pane');
const pushSwitch = (page: Page) => page.getByRole('switch', { name: '서버에서 휴대폰 알림 받기', exact: true });
const pushDetail = (page: Page) => page.locator('#server-push-detail');
const OFF = '꺼져 있습니다. 켜면 앱을 닫아 두어도 계정 서버가 확인한 소식(다시 맞추기 제안, 과부하 주, 서버가 가져온 사이버캠퍼스의 새 공지와 과제)을 이 휴대폰에 알립니다.';
const ON = '켜져 있습니다. 앱을 닫아 두어도 계정 서버가 확인한 소식을 이 휴대폰에 알리고, 위의 알림 민감도와 방해 금지 시간을 서버도 따릅니다.';

async function open(page: Page, sync: DeviceSyncFixtureOptions, android: AndroidFixtureOptions = {}, assistant: AssistantFixtureOptions = {}, extensions: Record<string, boolean> = {}) {
  await mockDesktop(page, { count: 3, extensions: { planner: true, ...extensions } });
  await mockBackButton(page);
  await mockAndroid(page, android);
  await mockDeviceSync(page, sync);
  await mockPlanner(page, { semester: true });
  await mockAssistant(page, assistant);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
}

async function openPane(page: Page, name: string) {
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name, exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
}

test('a phone without a Rhythm 계정 shows nothing of server push and asks the server nothing', async ({ page }) => {
  await open(page, {}, { authorization: 'authorized', schedule: { scheduled: 2 } });
  await openPane(page, '알림·백그라운드');
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeVisible();
  await expect(page.locator('#phone-notification-delivery')).toHaveText('휴대폰에서 블록 시작 전 알림과 할 일 알림은 미리 예약해 두어 앱이 닫혀 있어도 옵니다. 새 공지, 열람실 좌석, 다시 맞추기 제안, 과부하 주 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.');
  await expect(page.getByRole('heading', { name: '서버 알림', exact: true })).toHaveCount(0);
  await expect(pushSwitch(page)).toHaveCount(0);
  expect(await callCount(page, 'device_sync_push_status')).toBe(0);
});

test('서버에서 휴대폰 알림 받기 is off until turned on: the permission first, then the registration, and off again', async ({ page }) => {
  await open(page, ACCOUNT, { schedule: { scheduled: 2 } });
  await openPane(page, '알림·백그라운드');
  await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'false');
  await expect(pushDetail(page)).toHaveText(OFF);
  await expect(page.locator('#phone-notification-delivery')).toContainText('과부하 주는 계정 서버가 확인하므로 이 휴대폰에서 받으려면 아래의 ‘서버에서 휴대폰 알림 받기’를 켜 주세요.');
  await expect(page.locator('#quiet-hours-server')).toHaveCount(0);
  expect(await callCount(page, 'device_sync_push_set')).toBe(0);

  await pushSwitch(page).click();
  await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'true');
  await expect(pushDetail(page)).toHaveText(ON);
  await expect(pane(page).locator('#notifications .archive-feedback')).toHaveText('서버에서 휴대폰 알림 받기를 켰습니다.');
  // Android's prompt came first (answered Allow), then the registration.
  const order = await page.evaluate(() => (window as any).__fixture.calls.map((call: { command: string }) => call.command).filter((command: string) => ['notification_request_permission', 'device_sync_push_set'].includes(command)));
  expect(order).toEqual(['notification_request_permission', 'device_sync_push_set']);
  expect(await calls(page, 'device_sync_push_set')).toEqual([{ enabled: true }]);
  expect((await deviceSyncState(page)).checks.server_alerts).toBe(true);
  // What the server now does, and that it follows the quiet hours.
  await expect(page.locator('#quiet-hours-server')).toHaveText('계정 서버도 이 시간에는 서버 알림을 미뤘다가 보냅니다.');
  await expect(page.locator('#phone-notification-delivery')).toContainText('다시 맞추기 제안, 과부하 주와 계정 서버가 가져온 사이버캠퍼스 소식은 계정 서버가 보내므로 앱이 닫혀 있어도 옵니다.');

  await pushSwitch(page).click();
  await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'false');
  await expect(pane(page).locator('#notifications .archive-feedback')).toHaveText('서버에서 휴대폰 알림 받기를 껐습니다. 계정 서버에서 이 휴대폰의 등록을 지웠습니다.');
  expect(await calls(page, 'device_sync_push_set')).toEqual([{ enabled: true }, { enabled: false }]);
  expect((await deviceSyncState(page)).push.registered).toBe(false);
});

test("a server that keeps the shared feed names the school boards' new notices among what it sends (E1)", async ({ page }) => {
  await open(page, { ...ACCOUNT, feedAlerts: true }, { schedule: { scheduled: 2 } });
  await openPane(page, '알림·백그라운드');
  await expect(pushDetail(page)).toHaveText('꺼져 있습니다. 켜면 앱을 닫아 두어도 계정 서버가 확인한 소식(다시 맞추기 제안, 과부하 주, 학교 게시판의 새 공지, 서버가 가져온 사이버캠퍼스의 새 공지와 과제)을 이 휴대폰에 알립니다.');
  await pushSwitch(page).click();
  await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'true');
  await expect(page.locator('#phone-notification-delivery')).toHaveText('휴대폰에서 블록 시작 전 알림과 할 일 알림은 미리 예약해 두어 앱이 닫혀 있어도 옵니다. 다시 맞추기 제안, 과부하 주, 학교 게시판의 새 공지와 계정 서버가 가져온 사이버캠퍼스 소식은 계정 서버가 보내므로 앱이 닫혀 있어도 옵니다. 열람실 좌석 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.');
});

test("a server without the shared feed leaves the school boards' new notices to the phone", async ({ page }) => {
  await open(page, { ...ACCOUNT, push: { enabled: true, registered: true } }, { authorization: 'authorized', schedule: { scheduled: 2 } });
  await openPane(page, '알림·백그라운드');
  await expect(page.locator('#phone-notification-delivery')).toContainText('학교 게시판의 새 공지와 열람실 좌석 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.');
});

test('a refused permission keeps server push off, and a refused registration says why', async ({ page }) => {
  await open(page, { ...ACCOUNT, push: { refuse: true } }, { authorization: 'denied' });
  await openPane(page, '알림·백그라운드');
  await pushSwitch(page).click();
  await expect(pane(page).locator('#notifications [role=alert]')).toHaveText('알림 권한이 없어 서버 알림을 켜지 않았습니다. Android 설정에서 Rhythm의 알림을 허용한 뒤 다시 켜 주세요.');
  await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'false');
  expect(await callCount(page, 'device_sync_push_set')).toBe(0);
});

test('Firebase refusing the token leaves it off with the reason', async ({ page }) => {
  await open(page, { ...ACCOUNT, push: { refuse: true } }, { authorization: 'authorized' });
  await openPane(page, '알림·백그라운드');
  await pushSwitch(page).click();
  await expect(pane(page).locator('#notifications [role=alert]')).toHaveText('Firebase가 이 휴대폰의 알림 토큰을 주지 않았습니다. 잠시 뒤 다시 시도해 주세요.');
  await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'false');
  expect(await callCount(page, 'notification_request_permission')).toBe(0);
});

for (const [label, push, reason] of [
  ['an APK built without push', { inBuild: false }, '이 휴대폰 앱에는 서버 알림이 들어 있지 않습니다. 서버 알림이 들어 있는 APK를 설치해 주세요.'],
  ['a phone without Google Play services', { playServices: false }, '이 휴대폰에는 Google Play 서비스가 없어 서버 알림을 받을 수 없습니다.'],
  ['a server that sends no push', { served: false }, '이 서버는 휴대폰 알림을 보내지 않습니다. 서버 운영자에게 알려 주세요.'],
] as const) {
  test(`${label} says why and keeps the switch off`, async ({ page }) => {
    await open(page, { ...ACCOUNT, push }, { authorization: 'authorized' });
    await openPane(page, '알림·백그라운드');
    await expect(pushDetail(page)).toHaveText(reason);
    await expect(pushSwitch(page)).toBeDisabled();
    await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'false');
  });
}

test('a registration the server lost says so', async ({ page }) => {
  await open(page, { ...ACCOUNT, push: { enabled: true, registered: false } }, { authorization: 'authorized' });
  await openPane(page, '알림·백그라운드');
  await expect(pushDetail(page)).toHaveText('켜져 있지만 계정 서버에 이 휴대폰의 등록이 없습니다. 껐다가 다시 켜 주세요.');
  await expect(pushDetail(page)).toHaveClass(/error-text/);
});

for (const width of [358, 412]) {
  test(`at ${width} px the server push row and the account's AI 도우미 fit with thumb-sized controls`, async ({ page }) => {
    await page.setViewportSize({ width, height: 860 });
    await open(page, { ...ACCOUNT, push: { enabled: true, registered: true } }, { authorization: 'authorized', schedule: { scheduled: 1 } },
      { account: true, server: { host: 'opencode.ai', model: 'deepseek-v4.1-flash' } });
    await openPane(page, '알림·백그라운드');
    await expect(pushSwitch(page)).toHaveAttribute('aria-checked', 'true');
    expect(await wide(page)).toBeLessThanOrEqual(0);
    const group = page.getByRole('group', { name: '서버 알림', exact: true });
    expect(await smallControls(group)).toEqual([]);
    expect(await smallText(group)).toEqual([]);

    expect(await pressBack(page)).toBe('app');
    await openPane(page, 'AI 도우미');
    await expect(page.locator('#assistant-server-detail')).toHaveText('서버의 공용 키로 실행합니다 · 하루 한도 없음 · 모델 deepseek-v4.1-flash · 받는 곳 opencode.ai');
    expect(await wide(page)).toBeLessThanOrEqual(0);
    const settings = page.locator('#assistant-settings');
    expect(await smallControls(settings)).toEqual([]);
    expect(await smallText(settings)).toEqual([]);
    // ChatGPT on the phone: the same flow; a device with it connected runs the account's tasks while open.
    await page.getByRole('group', { name: '공급자 고르기', exact: true }).getByRole('button', { name: 'ChatGPT', exact: true }).click();
    await expect(page.locator('#assistant-chatgpt-detail')).toHaveText('이 기기에는 연결되어 있지 않습니다. ChatGPT가 연결된 기기가 열려 있을 때 대신 실행합니다.');
    expect(await wide(page)).toBeLessThanOrEqual(0);
    expect(await smallControls(settings)).toEqual([]);
    expect(await smallText(settings)).toEqual([]);
  });
}

test('a tapped server push opens what it was about', async ({ page }) => {
  await open(page, { ...ACCOUNT, push: { enabled: true, registered: true }, pushNotices: { 'cybercampus/A2026B1234_77': 1 } }, { authorization: 'authorized' }, {}, { cybercampus: true, calendar: true });
  const title = page.getByRole('heading', { level: 1 });
  await emitPushOpened(page, 'task/A202631099990101/report/7000010');
  await expect(title).toHaveText('과제·마감');
  // A notice this phone does not hold: 받은 소식.
  await emitPushOpened(page, 'notice/cybercampus/90210');
  await expect(title).toHaveText('받은 소식');
  // One it holds opens itself (F2a): the backend finds it by its source's key.
  await emitPushOpened(page, 'notice/cybercampus/A2026B1234_77');
  await expect(page.getByRole('region', { name: '보관된 공지 읽기', exact: true })).toBeVisible();
  await expect(page.getByRole('region', { name: '보관된 공지 읽기', exact: true })).toContainText('보관된 한국어 본문입니다.');
  await page.getByRole('region', { name: '보관된 공지 읽기', exact: true }).getByRole('button', { name: '목록으로 돌아가기', exact: true }).click();
  await emitPushOpened(page, 'overload/2026-11-30');
  await expect(title).toHaveText('캘린더');
  await expect(page.getByRole('group', { name: '캘린더 보기', exact: true }).getByRole('button', { name: '학기', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await emitPushOpened(page, 'replan/0193a5f0-0000-7000-8000-0000000000c1');
  await expect(title).toHaveText('오늘');
  // Something else only brought the app forward.
  await emitPushOpened(page, 'elsewhere/1');
  await expect(title).toHaveText('오늘');
});

test('a tapped 다시 맞추기 push whose proposal is not here yet takes one sync round before it looks again (Z12)', async ({ page }) => {
  // The push comes while the app is behind with its network cut, or before a started app's first round: the
  // proposal it names may arrive with the next round, so the tap runs one and then opens it (or says it is gone).
  await open(page, { ...ACCOUNT, push: { enabled: true, registered: true } }, { authorization: 'authorized' }, {}, { calendar: true });
  const before = await calls(page, 'device_sync_now');
  await emitPushOpened(page, 'replan/0193a5f0-0000-7000-8000-0000000000c9');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
  await expect(page.getByText('알림을 보낸 다시 맞추기 제안을 찾을 수 없습니다. 이미 지워졌을 수 있습니다.')).toBeVisible();
  expect((await calls(page, 'device_sync_now')).length).toBe(before.length + 1);
  const order = await page.evaluate(() => (window as any).__fixture.calls.map((call: { command: string; args: any }) => call.command + (call.args?.id ? ' ' + call.args.id : ''))
    .filter((said: string) => said === 'device_sync_now' || said.endsWith('0000000000c9')));
  expect(order).toEqual(['planner_get_replan_proposal 0193a5f0-0000-7000-8000-0000000000c9', 'device_sync_now', 'planner_get_replan_proposal 0193a5f0-0000-7000-8000-0000000000c9']);
});

test('a push tapped while Rhythm was closed opens what it was about once the shell is up, once (F2a)', async ({ page }) => {
  // The tap started the app: it waits in the backend until the page asks (push_opened.rs).
  await mockDesktop(page, { count: 3, extensions: { planner: true, cybercampus: true } });
  await mockBackButton(page);
  await mockAndroid(page, { authorization: 'authorized' });
  await mockDeviceSync(page, { ...ACCOUNT, push: { enabled: true, registered: true }, pushTapped: 'notice/cybercampus/A2026B1234_77', pushNotices: { 'cybercampus/A2026B1234_77': 1 } });
  await mockPlanner(page, { semester: true });
  await mockAssistant(page, {});
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  const reader = page.getByRole('region', { name: '보관된 공지 읽기', exact: true });
  await expect(reader).toBeVisible();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('받은 소식');
  // Taken once: closing it leaves the list, and nothing asks again.
  await reader.getByRole('button', { name: '목록으로 돌아가기', exact: true }).click();
  await expect(reader).toHaveCount(0);
  expect(await callCount(page, 'device_sync_push_opened')).toBe(1);
});
