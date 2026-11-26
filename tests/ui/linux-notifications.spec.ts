import { test, expect, type Page } from '@playwright/test';
import { callCount, mockDesktop, openSettings, permission } from './fixture';
import { linuxText, linuxUserAgent, mockLinux, type NotificationServer } from './linux-fixture';
import { mockPlanner } from './planner-fixture';

// Mocked IPC: how 설정 › 알림·백그라운드 presents Linux notifications (DECISIONS D79), not native
// behavior. The real path (a private session bus, a test notification server, Notify at the block's
// moment, ActionInvoked bringing 오늘 to the block) is scripts/real-app-check.mjs --scenario notifications.
test.use({ userAgent: linuxUserAgent });

async function open(page: Page, server: NotificationServer, tray = false) {
  // Without a tray host (mockDesktop's Linux answer) closing the window ends the app.
  await mockDesktop(page, { linuxDevelopment: !tray, extensions: { planner: true } });
  await mockLinux(page, { notificationServer: server });
  await mockPlanner(page);
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
}

function lastSavedSettings(page: Page) {
  return page.evaluate(() => {
    const calls = (window as any).__fixture.calls.filter((call: any) => call.command === 'proactive_save');
    return calls[calls.length - 1]?.args.settings;
  });
}

test('with a notification server the switches turn on and nothing asks for a permission', async ({ page }) => {
  await open(page, 'ready');
  const row = permission(page);
  await expect(row).toContainText('허용됨');
  await expect(row).toContainText('Linux에는 알림 권한 창이 없어, 데스크톱의 알림 서버가 응답하면 허용된 것으로 봅니다.');
  // No permission prompt exists to ask for; the refresh button reads the server again.
  await expect(page.getByRole('button', { name: '운영체제 알림 권한 요청', exact: true })).toHaveCount(0);
  await expect(page.locator('#notification-availability')).toHaveCount(0);
  await expect(page.getByText('개발 빌드에서는 운영체제 알림을 보내지 않습니다', { exact: false })).toHaveCount(0);

  const notifications = page.getByRole('switch', { name: '알림 활성화', exact: true });
  const blocks = page.getByRole('switch', { name: '블록 시작 전 알림', exact: true });
  await expect(notifications).toBeEnabled();
  await notifications.click();
  await expect(notifications).toHaveAttribute('aria-checked', 'true');
  await expect(blocks).toBeEnabled();
  await blocks.click();
  await expect.poll(() => lastSavedSettings(page)).toMatchObject({ notifications_enabled: true, block_reminders: true });
  await expect(page.getByRole('switch', { name: '다시 맞추기 제안 알림', exact: true })).toBeEnabled();
  await expect(page.getByLabel('알림 민감도', { exact: true })).toBeEnabled();

  // What closing the window does is said, not hidden: without a tray the app ends and so do notifications.
  await expect(page.locator('#linux-notification-lifetime')).toHaveText('알림은 Rhythm이 실행 중일 때만 옵니다. 이 기기에서는 시스템 트레이를 쓸 수 없어, 창을 닫으면 앱이 끝나고 알림도 멈춥니다.');
  expect(await callCount(page, 'notification_request_permission')).toBe(0);
});

test('a server without actions shows notifications that cannot be clicked, and says so', async ({ page }) => {
  await open(page, 'no-actions');
  await expect(permission(page)).toContainText('허용됨');
  await expect(page.locator('#notification-availability')).toHaveText(linuxText.notificationClicks);
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeEnabled();
});

test('without a notification server the row says where to look, and a refresh reads it again', async ({ page }) => {
  await open(page, 'none');
  const row = permission(page);
  await expect(row).toContainText('이 환경에서 사용할 수 없음');
  await expect(row).toContainText('데스크톱의 알림 서버가 응답하지 않습니다. 알림 서비스를 확인한 뒤 새로고침하세요.');
  await expect(page.locator('#notification-availability')).toHaveText(linuxText.notifications);
  await expect(page.getByRole('button', { name: '운영체제 알림 권한 요청', exact: true })).toHaveCount(0);
  // The choice can still be made; the passes send nothing until a server answers.
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeEnabled();

  await page.evaluate(() => (window as any).__fixture.setNotificationServer('ready'));
  await page.getByRole('button', { name: '알림 권한 상태 새로고침', exact: true }).click();
  await expect(row).toContainText('허용됨');
  await expect(page.locator('#notification-availability')).toHaveCount(0);
});

test('with a tray the note says how to keep notifications after closing the window', async ({ page }) => {
  await open(page, 'ready', true);
  await expect(page.locator('#linux-notification-lifetime')).toHaveText('알림은 Rhythm이 실행 중일 때만 옵니다. 지금은 창을 닫으면 앱이 끝나 알림도 멈춥니다. 백그라운드의 ‘창을 닫아도 계속 실행’을 켜면 창을 닫아도 알림이 옵니다.');
});

// The macOS-shaped default (the project's user agent) keeps its permission button and shows no Linux note.
test.describe('another desktop', () => {
  test.use({ userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15' });
  test('keeps its permission flow', async ({ page }) => {
    await mockDesktop(page);
    await page.goto('/');
    await openSettings(page, '알림·백그라운드');
    await expect(page.getByRole('button', { name: '운영체제 알림 권한 요청', exact: true })).toBeVisible();
    await expect(page.locator('#linux-notification-lifetime')).toHaveCount(0);
  });
});
