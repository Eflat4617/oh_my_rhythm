import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { ACCOUNT_PASSWORD, ACCOUNT_SERVER, mockDeviceSync, syncAccount, syncDevice, type DeviceSyncFixtureOptions } from './device-sync-fixture';
import { mockPlanner } from './planner-fixture';
import { mockBackButton, pressBack } from './phone-fixture';

// 설정 › 기기 동기화's Rhythm 계정 on the phone (PHASE8-PLAN §2.8, task C34) in Android's WebView, over
// mocked IPC: the account forms and the logged-in pane at a thumb's size on a 412 px and a 358 px
// screen, the phone's own device name, and the back button closing an open password form. The real
// WebView is the emulator's (lane Z).

const ORIGIN = ACCOUNT_SERVER;
const INVITE = 'Q8RT2-MZ4WN';

const title = (page: Page) => page.getByRole('heading', { level: 1 });
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const pane = (page: Page) => page.locator('#device-sync-settings');
const field = (page: Page, name: string) => pane(page).getByLabel(name, { exact: true });
const button = (page: Page, name: string) => pane(page).getByRole('button', { name, exact: true });
const small = (page: Page, selector: string, least = 44) => page.locator(selector).evaluateAll((elements, least) => elements
  .filter((element) => (element as HTMLElement).offsetParent !== null)
  .map((element) => ({ name: element.getAttribute('aria-label') ?? element.getAttribute('id') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
  .filter(({ box }) => box.width < least - 0.5 || box.height < least - 0.5)
  .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`), least);
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
const lastArgs = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls.filter((call: any) => call.command === command).at(-1)?.args, command);
const CONTROLS = '.device-sync :is(.button, .text-button, input)';

async function open(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockDeviceSync(page, { origin: ORIGIN, ...options });
  await mockPlanner(page, {});
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기' }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목' }).getByRole('button', { name: '기기 동기화', exact: true }).click();
  await expect(title(page)).toHaveText('기기 동기화');
}

async function fits(page: Page) {
  expect(await small(page, CONTROLS)).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
}

for (const width of [412, 358]) {
  test.describe(`${width} px`, () => {
    test.use({ viewport: { width, height: 860 } });

    test('the account forms are a thumb\'s size, the phone names itself and a login sends that name', async ({ page }) => {
      await open(page, { accounts: [syncAccount({ invite: INVITE })] });
      // The pane opens on the login: nothing to choose first (DECISIONS U48).
      await expect(pane(page).getByRole('group', { name: '연결 방식', exact: true })).toHaveCount(0);
      await expect(field(page, '기기 이름')).toHaveValue('Android 휴대폰');
      for (const label of ['아이디', '비밀번호', '기기 이름']) await expect(field(page, label)).toHaveCSS('font-size', '16px');
      await expect(field(page, '서버 주소')).toHaveCount(0);
      await fits(page);
      await button(page, '초대 코드로 시작').click();
      await expect(field(page, '새 비밀번호 확인')).toBeVisible();
      await fits(page);
      await button(page, '아이디와 비밀번호로 로그인').click();

      await field(page, '아이디').fill('minji');
      await field(page, '비밀번호').fill(ACCOUNT_PASSWORD);
      await button(page, '로그인').click();
      await expect(pane(page)).toContainText('아이디 minji · 이 기기의 이름 Android 휴대폰');
      expect(await lastArgs(page, 'device_sync_account_login')).toEqual({ account: 'minji', password: ACCOUNT_PASSWORD, name: 'Android 휴대폰' });
    });

    test('the logged-in pane fits, and the back button closes an open password form', async ({ page }) => {
      await open(page, { state: 'on', account: 'minji', deviceName: 'Android 휴대폰', lastSuccessAt: new Date().toISOString(), serverKey: 'needed', devices: [syncDevice()] });
      await expect(page.locator('#device-sync-work')).toHaveText('열쇠를 기다리는 중');
      await button(page, '기기 목록 보기').click();
      await expect(page.locator('#device-sync-devices')).toBeVisible();
      await fits(page);
      // The state of 서버 작업 stays beside its row.
      const work = (await page.locator('#device-sync-work').boundingBox())!;
      expect(work.x).toBeGreaterThan(page.viewportSize()!.width / 2);

      const opener = button(page, '비밀번호 바꾸기');
      await opener.click();
      await expect(field(page, '지금 비밀번호')).toBeVisible();
      await fits(page);
      expect(await pressBack(page)).toBe('app');
      await expect(page.getByRole('form', { name: '비밀번호 바꾸기', exact: true })).toHaveCount(0);
      await expect(opener).toBeFocused();
      await button(page, '재설정 초대 코드 넣기').click();
      await expect(field(page, '초대 코드')).toBeVisible();
      await fits(page);
      expect(await pressBack(page)).toBe('app');
      await expect(page.getByRole('form', { name: '재설정 초대 코드 넣기', exact: true })).toHaveCount(0);
      // With nothing open, back leaves the pane for the settings list.
      expect(await pressBack(page)).toBe('app');
      await expect(page.getByRole('navigation', { name: '설정 항목' })).toBeVisible();
    });
  });
}
