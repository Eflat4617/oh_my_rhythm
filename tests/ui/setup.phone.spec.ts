import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop } from './fixture';
import { mockBackButton } from './phone-fixture';
import { androidText, mockAndroid } from './android-fixture';
import { mockPlanner } from './planner-fixture';
import { shot } from './sheet-fixture';
import { smallControls, smallText, wide } from './phone-measure';

// The first run on the phone (PHASE6-PLAN §2.1, §2.3, task C32) in Android's WebView, over mocked IPC
// with the Android backend's answers: the same steps in one column clear of the system bars, the
// step's actions kept at the bottom within a thumb's reach, every control a thumb's size, and the
// steps that differ on the phone (공지 분류 without a model, 백그라운드 실행 without a tray). The real
// WebView is checked on the emulator (Z5).

const sources = [
  { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: false },
  { id: 'cybercampus', name: '강의 공지', organization: '사이버캠퍼스', supported: true, subscribed: false, family: 'cybercampus' },
];
const steps = ['Rhythm에 오신 것을 환영합니다', '사용할 기능 고르기', '계획에 쓸 시간', '받아 볼 게시판', '사이버캠퍼스 연결', '관심사', '공지 분류', '백그라운드 실행', '알림', '준비가 끝났습니다'];
const title = (page: Page, name: string) => page.getByRole('heading', { level: 1, name, exact: true });
const footer = (page: Page) => page.locator('.setup-footer');

async function open(page: Page) {
  await mockDesktop(page, { onboardingNeeded: true, extensions: { planner: true }, sourceList: sources });
  await mockBackButton(page);
  await mockAndroid(page);
  await mockPlanner(page);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await expect(title(page, steps[0])).toBeFocused();
}

test('every step fits the phone in one column, its actions at the bottom within reach', async ({ page }) => {
  test.setTimeout(60_000);
  await open(page);
  // The insets the Android side sets on <html>.
  await page.evaluate(() => {
    document.documentElement.style.setProperty('--android-inset-top', '40px');
    document.documentElement.style.setProperty('--android-inset-bottom', '48px');
  });
  const viewport = page.viewportSize()!;
  await expect(page.getByRole('navigation', { name: '기본 탐색' })).toHaveCount(0);
  for (const [index, name] of steps.entries()) {
    if (index) {
      await page.getByRole('button', { name: '다음', exact: true }).click();
      await expect(title(page, name)).toBeFocused();
      await page.waitForTimeout(250);
    }
    expect(await wide(page), name).toBeLessThanOrEqual(0);
    expect(await smallControls(page.locator('.setup-flow')), name).toEqual([]);
    expect(await smallText(page.locator('.setup-body')), name).toEqual([]);
    expect((await page.locator('.setup-flow .brand').boundingBox())!.y, name).toBeGreaterThanOrEqual(40);
    await expect(title(page, name)).toHaveCSS('font-size', '22px');
    // The footer stays on the screen's bottom edge, above the navigation bar, however long the step.
    await page.evaluate(() => window.scrollTo(0, 0));
    const bar = (await footer(page).boundingBox())!;
    expect(bar.y + bar.height, name).toBeCloseTo(viewport.height, 0);
    expect(await footer(page).evaluate((element) => parseFloat(getComputedStyle(element).paddingBottom)), name).toBeGreaterThanOrEqual(48);
    for (const button of await footer(page).locator('.button').all()) expect((await button.boundingBox())!.height, name).toBeGreaterThanOrEqual(48);
    await shot(page, `setup-${index + 1}`);
    if (name === '사용할 기능 고르기') {
      for (const extension of ['서강대학교 공지', '사이버캠퍼스', '나를 위한 소식', 'AI 분류', '알림·백그라운드']) {
        const toggle = page.getByRole('switch', { name: `${extension} 사용 설정`, exact: true });
        if ((await toggle.getAttribute('aria-checked')) !== 'true') await toggle.click();
      }
      await expect(page.getByRole('list', { name: '초기 설정 단계' }).getByRole('listitem')).toHaveCount(steps.length);
    }
  }
});

test('the phone\'s steps: 공지 분류 without a model, 백그라운드 실행 without a tray, 사이버캠퍼스 after device sync, 알림 without the live count', async ({ page }) => {
  await open(page);
  await page.getByRole('button', { name: '다음', exact: true }).click();
  for (const extension of ['사이버캠퍼스', 'AI 분류', '알림·백그라운드']) {
    const toggle = page.getByRole('switch', { name: `${extension} 사용 설정`, exact: true });
    if ((await toggle.getAttribute('aria-checked')) !== 'true') await toggle.click();
  }
  // Steps on with 다음, one at a time, to the one named.
  const go = async (name: string) => {
    for (;;) {
      const current = await page.locator('#setup-title').textContent();
      if (current === name) break;
      await page.getByRole('button', { name: '다음', exact: true }).click();
      await expect(page.locator('#setup-title')).not.toHaveText(current!);
    }
    await expect(title(page, name)).toBeFocused();
  };

  await go('사이버캠퍼스 연결');
  await expect(page.locator('#cybercampus-sync-first')).toBeVisible();

  const before = await callCount(page, 'ai_snapshot');
  await go('공지 분류');
  await expect(page.locator('.setup-header p')).toHaveText('학교 공지를 주제별로 나누고 비슷한 공지를 묶습니다. 휴대폰에서는 공지 피드가 미리 나눈 분류와 비슷한 공지를 그대로 보여 줍니다.');
  await expect(page.locator('#setup-ai-feed')).toHaveText(androidText.localAi);
  await expect(page.getByRole('button', { name: /다운로드 및 설치$/ })).toHaveCount(0);
  // Nothing to install, so the step does not poll the model state.
  await page.waitForTimeout(1500);
  expect(await callCount(page, 'ai_snapshot')).toBe(before);

  await go('백그라운드 실행');
  // What the step turns on runs while the app is open, and on in the background once 백그라운드에서 계속 실행 is on (B33).
  await expect(page.locator('.setup-header p')).toHaveText('처음에는 모두 꺼져 있습니다. 휴대폰에서는 앱이 열려 있을 때만 동작하고, 나중에 설정 › 알림·백그라운드에서 ‘백그라운드에서 계속 실행’을 켜면 다른 앱으로 가거나 화면을 꺼도 계속됩니다.');
  // 백그라운드에서 계속 실행 (B33) is turned on later in 설정, not in the first run, which reads nothing of it.
  await expect(page.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true })).toBeDisabled();
  await expect(page.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true })).toHaveAccessibleDescription('처음 설정에서는 켜지 않습니다. 켜면 다른 앱으로 가거나 화면을 꺼도 확인과 알림이 계속되며, 나중에 설정 › 알림·백그라운드에서 켤 수 있습니다.');
  expect(await callCount(page, 'background_status')).toBe(0);
  await expect(page.getByRole('switch', { name: '로그인 시 자동 시작' })).toHaveCount(0);
  await expect(page.getByRole('switch', { name: '자동 동기화', exact: true })).toBeVisible();

  await go('알림');
  // Which reminders come with the app closed, but no live count of what Android holds (B31).
  await expect(page.locator('#phone-notification-delivery')).toBeVisible();
  await expect(page.locator('#phone-scheduled')).toHaveCount(0);
  expect(await callCount(page, 'notification_schedule_status')).toBe(0);

  await go('준비가 끝났습니다');
  const summary = page.getByRole('group', { name: '선택한 설정' });
  await expect(summary.locator('.settings-row').filter({ hasText: '공지 분류' })).toContainText('공지 피드');
  await page.getByRole('button', { name: '시작하기', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '기본 탐색', exact: true })).toBeVisible();
  expect(await callCount(page, 'complete_onboarding')).toBe(1);
});
