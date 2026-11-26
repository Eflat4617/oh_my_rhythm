import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop, navigate } from './fixture';
import { mockPlanner, plannerTerm } from './planner-fixture';
import { deviceSyncState, mockDeviceSync, type DeviceSyncFixtureOptions } from './device-sync-fixture';

// 서버가 확인합니다 on the desktop (PHASE8-PLAN §2.1, §2.6, §2.8, task C36; B38): on a device logged in to
// a Rhythm 계정 the account's server detects 다시 맞추기 and checks the 과부하 주, so 설정 › 계획, 설정 › 학기
// and the calendar's 학기 view show the account's switches (`server_settings`) instead of this device's.
// A device without a server, or one whose credential store cannot say its login now, shows what it
// always did (DECISIONS U41⑥), and a desktop never asks for server push. Only the IPC boundary is mocked.

test.use({ timezoneId: 'Asia/Seoul' });

const term = plannerTerm({ title: '2026년 2학기', start_date: '2026-09-01', end_date: '2026-12-21' });
const ACCOUNT: DeviceSyncFixtureOptions = { state: 'on', account: 'minji' };
const calls = (page: Page, command: string) => page.evaluate((name) => (window as any).__fixture.calls.filter((call: { command: string }) => call.command === name).map((call: { args: unknown }) => call.args), command);

async function open(page: Page, sync: DeviceSyncFixtureOptions) {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
  await mockDesktop(page, { extensions: { planner: true, calendar: true } });
  await mockDeviceSync(page, sync);
  await mockPlanner(page, { semester: true, terms: [term] });
  await page.goto('/');
}

async function openPane(page: Page, name: string) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name, exact: true }).click();
}

const replanSwitch = (page: Page) => page.getByRole('switch', { name: '다시 맞추기 제안 자동으로 찾기', exact: true });
const overloadSwitch = (page: Page) => page.getByRole('switch', { name: '과부하 주 알림', exact: true });

for (const [label, sync] of [['without a server', {}], ['whose login cannot be read now', { state: 'on', account: null }]] as [string, DeviceSyncFixtureOptions][]) {
  test(`a device ${label} keeps its own switches and nothing of the server shows`, async ({ page }) => {
    await open(page, sync);
    await openPane(page, '계획');
    await expect(replanSwitch(page)).toBeVisible();
    await expect(page.getByText(/서버가 확인합니다/)).toHaveCount(0);
    await replanSwitch(page).click();
    await expect.poll(() => callCount(page, 'proactive_save')).toBe(1);
    expect(await callCount(page, 'device_sync_server_checks_set')).toBe(0);

    await openPane(page, '학기');
    await expect(overloadSwitch(page)).toBeVisible();
    await expect(page.locator('#overload-on-server')).toHaveCount(0);

    await openPane(page, '알림·백그라운드');
    await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeVisible();
    await expect(page.getByRole('heading', { name: '서버 알림', exact: true })).toHaveCount(0);
    await expect(page.getByText(/서버가 확인합니다/)).toHaveCount(0);
    expect(await callCount(page, 'device_sync_push_status')).toBe(0);
  });
}

test('on an account\'s desktop 다시 맞추기 detection is the server\'s switch, saved for the account', async ({ page }) => {
  await open(page, { ...ACCOUNT, serverChecks: { replan_detection: true, server_alerts: true } });
  await openPane(page, '계획');
  await expect(page.locator('#replan-on-server')).toHaveText('서버가 확인합니다 · 이 계정의 모든 기기에 적용됩니다.');
  await expect(replanSwitch(page)).toHaveAttribute('aria-checked', 'true');
  await replanSwitch(page).click();
  await expect(replanSwitch(page)).toHaveAttribute('aria-checked', 'false');
  await expect(page.locator('#replan .archive-feedback')).toHaveText('계정 서버가 다시 맞추기 제안을 찾지 않습니다.');
  expect(await calls(page, 'device_sync_server_checks_set')).toEqual([{ input: { replanDetection: false, overloadCheck: false, serverAlerts: true } }]);
  // The device's own setting is not the one that counts here.
  expect(await callCount(page, 'proactive_save')).toBe(0);
  expect((await deviceSyncState(page)).checks).toEqual({ replan_detection: false, overload_check: false, server_alerts: true });
});

test('on an account\'s desktop the 과부하 주 is the account\'s switch, in 설정 › 학기 and in the 학기 view', async ({ page }) => {
  await open(page, ACCOUNT);
  await openPane(page, '학기');
  // No phone takes server alerts yet: the desktop still announces the week itself (F2a).
  await expect(page.locator('#overload-on-server')).toHaveText('서버가 확인합니다 · 이 기기는 동기화된 계획으로 같은 주를 직접 알립니다. 이 계정의 모든 기기에 적용됩니다.');
  await expect(overloadSwitch(page)).toHaveAttribute('aria-checked', 'false');
  await overloadSwitch(page).click();
  await expect(overloadSwitch(page)).toHaveAttribute('aria-checked', 'true');
  expect(await calls(page, 'device_sync_server_checks_set')).toEqual([{ input: { replanDetection: false, overloadCheck: true, serverAlerts: false } }]);
  expect(await callCount(page, 'planner_save_semester_settings')).toBe(0);

  await navigate(page, '캘린더');
  await page.getByRole('group', { name: '캘린더 보기', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  const box = page.getByRole('checkbox', { name: '과부하 주 알림', exact: true });
  await expect(box).toBeChecked();
  await expect(page.locator('#term-overload-server')).toContainText('서버가 확인합니다 · ');
  await box.uncheck();
  await expect(box).not.toBeChecked();
  expect((await calls(page, 'device_sync_server_checks_set')).at(-1)).toEqual({ input: { replanDetection: false, overloadCheck: false, serverAlerts: false } });
  expect(await callCount(page, 'planner_save_semester_settings')).toBe(0);

  // The desktop has no server push of its own; it holds the account's switch for every phone (F2a).
  await openPane(page, '알림·백그라운드');
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: '서버 알림', exact: true })).toBeVisible();
  await expect(page.getByRole('switch', { name: '서버에서 휴대폰 알림 받기', exact: true })).toHaveCount(0);
  expect(await callCount(page, 'device_sync_push_status')).toBe(0);
});

test('the account\'s 서버 알림 switch turns the server\'s pushes off for every phone, and on (F2a)', async ({ page }) => {
  await open(page, { ...ACCOUNT, serverChecks: { server_alerts: true, overload_check: true } });
  await openPane(page, '알림·백그라운드');
  const accountSwitch = page.getByRole('switch', { name: '이 계정의 서버 알림', exact: true });
  await expect(accountSwitch).toHaveAttribute('aria-checked', 'true');
  await expect(page.locator('#server-alerts-detail')).toHaveText('켜져 있습니다. 계정 서버가 ‘서버에서 휴대폰 알림 받기’를 켠 휴대폰에 알립니다. 이 계정의 모든 기기에 적용됩니다.');
  await accountSwitch.click();
  await expect(accountSwitch).toHaveAttribute('aria-checked', 'false');
  await expect(page.locator('#server-alerts-detail')).toHaveText('꺼져 있습니다. 계정 서버는 어느 휴대폰에도 알리지 않습니다. 휴대폰에서 ‘서버에서 휴대폰 알림 받기’를 켜면 다시 켜집니다.');
  await expect(page.getByText('이 계정의 서버 알림을 껐습니다. 계정 서버는 어느 휴대폰에도 알리지 않습니다.', { exact: true })).toBeVisible();
  // The other switches stay as they were.
  expect(await calls(page, 'device_sync_server_checks_set')).toEqual([{ input: { replanDetection: false, overloadCheck: true, serverAlerts: false } }]);
  await accountSwitch.click();
  await expect(accountSwitch).toHaveAttribute('aria-checked', 'true');
  expect((await calls(page, 'device_sync_server_checks_set')).at(-1)).toEqual({ input: { replanDetection: false, overloadCheck: true, serverAlerts: true } });
});
