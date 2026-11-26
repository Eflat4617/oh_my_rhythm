import { test, expect, type Page } from '@playwright/test';
import { callCount, mockDesktop, openSettings } from './fixture';
import { linuxText, linuxUserAgent, mockLinux, type Autostart, type Tray } from './linux-fixture';

// Mocked IPC: how 설정 › 알림·백그라운드 presents Linux's tray and login startup (DECISIONS D80), not native
// behavior. The real path (a private session bus with a test StatusNotifierWatcher, the window hidden and
// brought back from the tray's menu, a host going away, an XDG autostart entry written and removed) is
// scripts/real-app-check.mjs --scenario tray.
test.use({ userAgent: linuxUserAgent });

async function open(page: Page, tray: Tray, autostart: Autostart = 'development') {
  await mockDesktop(page, { linuxDevelopment: true });
  await mockLinux(page, { tray, autostart });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
}

const background = (page: Page) => page.getByRole('switch', { name: '창을 닫아도 백그라운드에서 실행', exact: true });
const login = (page: Page) => page.getByRole('switch', { name: '로그인 시 자동 시작', exact: true });
const hidden = (page: Page) => page.getByRole('switch', { name: '로그인 후 창 숨기기', exact: true });
const lifetime = (page: Page) => page.locator('#linux-notification-lifetime');
const NO_TRAY = '알림은 Rhythm이 실행 중일 때만 옵니다. 이 기기에서는 시스템 트레이를 쓸 수 없어, 창을 닫으면 앱이 끝나고 알림도 멈춥니다.';

test('with a tray host, closing the window can keep Rhythm running', async ({ page }) => {
  await open(page, 'ready');
  await expect(page.locator('#tray-availability')).toHaveCount(0);
  await expect(background(page)).toBeEnabled();
  await expect(lifetime(page)).toHaveText('알림은 Rhythm이 실행 중일 때만 옵니다. 지금은 창을 닫으면 앱이 끝나 알림도 멈춥니다. 백그라운드의 ‘창을 닫아도 계속 실행’을 켜면 창을 닫아도 알림이 옵니다.');
  await background(page).click();
  await expect(background(page)).toHaveAttribute('aria-checked', 'true');
  expect(await callCount(page, 'lifecycle_set_close_to_background')).toBe(1);
  await expect(lifetime(page)).toHaveText('알림은 Rhythm이 실행 중일 때만 옵니다. 창을 닫아도 트레이에서 계속 실행되는 동안 알림이 오고, 앱을 끝내면 멈춥니다.');
  await expect(page.getByText('Linux 개발 빌드에서는', { exact: false })).toHaveCount(0);
});

test('without a host to show the icon, closing the window still quits and the row says why', async ({ page }) => {
  await open(page, 'no-host');
  await expect(background(page)).toBeDisabled();
  await expect(page.locator('#tray-availability')).toHaveText(linuxText.trayNoHost);
  await expect(page.locator('#tray-availability')).toContainText('AppIndicator');
  await expect(lifetime(page)).toHaveText(NO_TRAY);
  expect(await callCount(page, 'lifecycle_set_close_to_background')).toBe(0);
});

test('without the AppIndicator library the row names the package to install', async ({ page }) => {
  await open(page, 'no-library');
  await expect(background(page)).toBeDisabled();
  await expect(page.locator('#tray-availability')).toHaveText(linuxText.trayNoLibrary);
  await expect(page.locator('#tray-availability')).toContainText('libayatana-appindicator3-1');
  await expect(lifetime(page)).toHaveText(NO_TRAY);
});

test('a host that goes away turns closing back into quitting, keeping the choice', async ({ page }) => {
  await open(page, 'ready');
  await background(page).click();
  await expect(background(page)).toHaveAttribute('aria-checked', 'true');
  await page.evaluate(() => (window as any).__fixture.setTray('no-host'));
  // The pane reads the state again when it opens.
  await openSettings(page, 'AI');
  await openSettings(page, '알림·백그라운드');
  await expect(background(page)).toBeDisabled();
  await expect(background(page)).toHaveAttribute('aria-checked', 'true');
  await expect(page.locator('#tray-availability')).toHaveText(linuxText.trayNoHost);
  await expect(lifetime(page)).toHaveText(NO_TRAY);
  // Back with a host, the choice holds again.
  await page.evaluate(() => (window as any).__fixture.setTray('ready'));
  await openSettings(page, 'AI');
  await openSettings(page, '알림·백그라운드');
  await expect(background(page)).toBeEnabled();
  await expect(lifetime(page)).toHaveText('알림은 Rhythm이 실행 중일 때만 옵니다. 창을 닫아도 트레이에서 계속 실행되는 동안 알림이 오고, 앱을 끝내면 멈춥니다.');
});

test('the installed app turns login startup on and off', async ({ page }) => {
  await open(page, 'ready', 'installed');
  await expect(page.locator('#autostart-availability')).toHaveCount(0);
  await expect(login(page)).toBeEnabled();
  await expect(login(page)).toHaveAttribute('aria-checked', 'false');
  await expect(hidden(page)).toBeDisabled();
  await login(page).click();
  await expect(login(page)).toHaveAttribute('aria-checked', 'true');
  await expect(hidden(page)).toBeEnabled();
  await hidden(page).click();
  await expect(hidden(page)).toHaveAttribute('aria-checked', 'true');
  // A notification switch in the same pane saves the settings with the login choice just made, not the one
  // the notification part read when it opened.
  await page.getByRole('switch', { name: '알림 활성화', exact: true }).click();
  await expect.poll(() => page.evaluate(() => {
    const saves = (window as any).__fixture.calls.filter((call: any) => call.command === 'proactive_save');
    return saves[saves.length - 1]?.args.settings;
  })).toMatchObject({ notifications_enabled: true, launch_at_login: true });
  await login(page).click();
  await expect(login(page)).toHaveAttribute('aria-checked', 'false');
  expect(await callCount(page, 'lifecycle_set_launch_at_login')).toBe(2);
  expect(await callCount(page, 'lifecycle_set_start_hidden')).toBe(1);
});

test('a development build keeps login startup off and says where it works', async ({ page }) => {
  await open(page, 'ready', 'development');
  await expect(login(page)).toBeDisabled();
  await expect(page.locator('#autostart-availability')).toHaveText(linuxText.autostartNotInstalled);
  await expect(page.getByText('운영체제의 등록 상태를 확인할 수 없습니다.', { exact: true })).toHaveCount(0);
  await expect(hidden(page)).toBeDisabled();
  expect(await callCount(page, 'lifecycle_set_launch_at_login')).toBe(0);
});
