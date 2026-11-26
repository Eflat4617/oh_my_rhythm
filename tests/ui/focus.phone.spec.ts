import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockPlanner, plannerFocusState, plannerSession, plannerTask } from './planner-fixture';
import { mockBackButton, pressBack } from './phone-fixture';

// 집중 on the phone (PHASE6-PLAN §2.1, §2.11, task C28; DECISIONS D65) in Android's WebView, over mocked
// IPC: a running session's card fills the page with a large clock and its buttons at the bottom, and
// a session this device left active is not 확인 필요: Android ends a backgrounded app without telling
// it, which is not quitting, so the session counts on by the wall clock. The real WebView is checked
// on the emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const research = plannerTask({ id: '01937000-0000-7000-8000-0000000000a1', title: '자료 조사', due_at: '2026-11-24T08:45:00.000Z' });
// Started at 9:30 and last written at 9:55 with 25 minutes counted: 30 minutes at 10:00.
const running = plannerSession({
  id: '01937000-0000-7000-8000-00000000f001', task_id: research.id, task_title: research.title, state: 'active',
  started_at: '2026-11-24T00:30:00.000Z', focused_sec: 1500, updated_at: '2026-11-24T00:55:00.000Z',
});

const title = (page: Page) => page.getByRole('heading', { level: 1 });
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const focusBar = (page: Page) => page.locator('.phone-focus');
const card = (page: Page) => page.getByRole('region', { name: research.title, exact: true });
const timer = (page: Page) => page.getByRole('timer', { name: '집중한 시간' });

async function open(page: Page, session = running) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks: [research], sessions: [session] });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
}

test('a session this device left running is not 확인 필요 on the phone: it counts on by the wall clock', async ({ page }) => {
  await open(page);
  // On the desktop the first read of an active session of this device asks to end or keep it (R8).
  await expect(focusBar(page)).toHaveAccessibleName('집중 중 · 자료 조사');
  await focusBar(page).click();
  await expect(title(page)).toHaveText('집중');
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await expect(page.getByText('지난번 집중이 멈추지 않은 채 남아 있습니다')).toHaveCount(0);
  await expect(page.locator('#focus-phone-note')).toHaveText('앱을 닫아도 일시정지하거나 끝낼 때까지 집중한 시간을 셉니다.');
  await expect(timer(page)).toHaveText('30:00');
  await expect(card(page).getByRole('button')).toHaveText(['일시정지', '끝내기']);
  // The app was away for ten minutes: they count.
  await page.clock.setFixedTime(new Date('2026-11-24T10:10:00+09:00'));
  await expect(timer(page)).toHaveText('40:00');
});

test('a running session fills the page: a large clock in the middle and the buttons at the bottom', async ({ page }) => {
  await open(page);
  await focusBar(page).click();
  await expect(timer(page)).toHaveText('30:00');
  const box = (await card(page).boundingBox())!;
  const dock = (await page.locator('.phone-dock').boundingBox())!;
  const clock = (await timer(page).boundingBox())!;
  // The card reaches down to the tabs.
  expect(box.y + box.height).toBeGreaterThan(dock.y - 48);
  expect(box.y + box.height).toBeLessThanOrEqual(dock.y);
  expect(parseFloat(await timer(page).evaluate((element) => getComputedStyle(element).fontSize))).toBeGreaterThanOrEqual(56);
  await expect(timer(page)).toHaveCSS('text-align', 'center');
  // The clock is in the card's middle third.
  const middle = clock.y + clock.height / 2;
  expect(middle).toBeGreaterThan(box.y + box.height / 3);
  expect(middle).toBeLessThan(box.y + (box.height * 2) / 3);
  // 일시정지 and 끝내기 share the last row, at least 52 px, where the thumb reaches.
  const pause = (await card(page).getByRole('button', { name: '일시정지' }).boundingBox())!;
  const end = (await card(page).getByRole('button', { name: '끝내기' }).boundingBox())!;
  expect(pause.y).toBe(end.y);
  expect(pause.height).toBeGreaterThanOrEqual(52);
  expect(pause.y).toBeGreaterThan(clock.y + clock.height);
  expect(box.y + box.height - (pause.y + pause.height)).toBeLessThanOrEqual(24);
  // 오늘 is a tab and a press of the back button away.
  await expect(page.getByRole('button', { name: '오늘로 돌아가기' })).toHaveCount(0);
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
  await expect(tabs(page).getByRole('button', { name: '오늘', exact: true })).toHaveAttribute('aria-current', 'page');
});

test('pause, resume, end and the review with thumb-sized buttons', async ({ page }) => {
  await open(page);
  await focusBar(page).click();
  const toggle = card(page).getByRole('button', { name: '일시정지' });
  await toggle.click();
  await expect(card(page).getByRole('button', { name: '다시 시작' })).toBeFocused();
  await expect(card(page).locator('.focus-state')).toHaveText('일시정지');
  await expect(page.locator('#focus-phone-note')).toBeVisible();
  await card(page).getByRole('button', { name: '다시 시작' }).click();
  await expect(card(page).locator('.focus-state')).toHaveText('집중 중');
  await card(page).getByRole('button', { name: '끝내기' }).click();

  const review = page.getByRole('region', { name: '이번 집중은 어땠나요?' });
  await expect(review.getByRole('heading')).toBeFocused();
  // Done, the card no longer stretches; the note and the buttons are gone.
  await expect(page.locator('#focus-phone-note')).toHaveCount(0);
  await expect(card(page).getByRole('button')).toHaveCount(0);
  const chips = review.getByRole('group', { name: '영향을 준 것 (선택)' }).getByRole('button');
  const outcomes = review.getByRole('group', { name: '결과' }).getByRole('button');
  for (const button of [...await chips.all(), ...await outcomes.all()]) expect((await button.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  // The three outcomes share one row.
  const ys = await outcomes.evaluateAll((buttons) => buttons.map((button) => button.getBoundingClientRect().y));
  expect(new Set(ys).size).toBe(1);
  await chips.filter({ hasText: '방해받음' }).click();
  await outcomes.filter({ hasText: '다 했음' }).click();
  await expect(page.getByRole('heading', { name: '회고를 남겼습니다' })).toBeFocused();
  expect((await plannerFocusState(page)).reviews).toEqual([expect.objectContaining({ outcome: 'done', reason_chips: ['interrupted'] })]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
});

test('another device\'s session says so instead of the phone\'s note', async ({ page }) => {
  await open(page, { ...running, this_device: false, client_id: '01937000-0000-7000-8000-0000000000e1' });
  await expect(focusBar(page)).toHaveAccessibleName('집중 중 · 다른 기기 · 자료 조사');
  await focusBar(page).click();
  await expect(page.locator('#focus-elsewhere')).toBeVisible();
  await expect(page.locator('#focus-phone-note')).toHaveCount(0);
});
