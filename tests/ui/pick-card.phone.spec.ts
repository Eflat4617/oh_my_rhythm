import { expect, test, type CDPSession, type Locator, type Page } from '@playwright/test';
import { mockDesktop, type FixtureOptions } from './fixture';
import { EDGE_GUARD } from '../../src/lib/pick-card';

// 나를 위한 소식's cards on the phone (task F1, DECISIONS U37) in Android's WebView user agent with
// touch, over mocked IPC: a card is the title, its board and date, three lines of the body and the
// 44 px buttons, and a finger swiping it right sets 관심 있어요, left 관심 없어요. The touches are
// Chromium's own (CDP Input.dispatchTouchEvent), so touch-action and the page's scroll take part;
// how it feels under a real finger in Android's WebView is not checked here.

interface FixtureCall { command: string; args: Record<string, unknown> }
const calls = async (page: Page) => (await page.evaluate(() => (window as unknown as { __fixture: { calls: FixtureCall[] } }).__fixture.calls))
  .filter((call) => call.command === 'personalization_set_feedback');
const bodies = [
  '2026학년도 2학기 교내 장학금 신청을 아래와 같이 안내합니다. 신청 기간은 12월 1일부터 12월 5일까지이며, 신청서와 성적증명서를 학생지원팀에 제출해 주세요. 자세한 자격 요건은 첨부 파일을 확인하시기 바랍니다.',
  '',
  '겨울방학 현장실습에 참여할 학생을 모집합니다.',
  '해커톤 참가팀을 모집합니다.',
];

async function open(page: Page, options: FixtureOptions = {}) {
  await mockDesktop(page, { count: 4, sourceList: [{ id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true }], extensions: { recommendations: true, week: true }, ...options });
  await page.addInitScript((bodies) => {
    (window as any).__fixture.entries.forEach((entry: { snippet: string }, index: number) => { entry.snippet = bodies[index] ?? entry.snippet; });
  }, bodies);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await expect(cards(page)).toHaveCount(4);
}
const picks = (page: Page) => page.getByRole('region', { name: '오늘의 추천', exact: true });
const cards = (page: Page) => picks(page).locator('.pick-card');
const card = (page: Page, n: number) => cards(page).filter({ has: page.getByRole('button', { name: new RegExp(`^한국어 공지 0${n} `) }) });
const button = (page: Page, n: number, name: '관심 있어요' | '관심 없어요') => page.getByRole('group', { name: `한국어 공지 0${n} 추천 피드백`, exact: true }).getByRole('button', { name, exact: true });
const moved = (target: Locator) => target.locator('.pick-face').evaluate((face) => getComputedStyle(face).transform);

/** One finger, as Chromium's input pipeline takes it. */
class Finger {
  constructor(private cdp: CDPSession) {}
  static async on(page: Page) { return new Finger(await page.context().newCDPSession(page)); }
  down(x: number, y: number) { return this.cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y, id: 1 }] }); }
  move(x: number, y: number) { return this.cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x, y, id: 1 }] }); }
  up() { return this.cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }); }
}

/** Swipes a card from its middle (or `fromX`) by (dx, dy) in steps; `hold` waits before lifting, so the release has no speed. */
async function swipe(page: Page, target: Locator, dx: number, { dy = 0, steps = 12, hold = 0, fromX, lift = true }: { dy?: number; steps?: number; hold?: number; fromX?: number; lift?: boolean } = {}) {
  const box = (await target.locator('.pick-face').boundingBox())!;
  const x = fromX ?? box.x + box.width / 2;
  const y = box.y + Math.min(box.height / 2, 60);
  const finger = await Finger.on(page);
  await finger.down(x, y);
  for (let step = 1; step <= steps; step++) await finger.move(x + (dx * step) / steps, y + (dy * step) / steps);
  if (hold) await page.waitForTimeout(hold);
  if (lift) await finger.up();
  return finger;
}

test('a card on the phone: the title, its board and date, three lines of the body and 44 px buttons', async ({ page }) => {
  await open(page);
  await expect(picks(page).locator('.pick-hint')).toHaveText('카드를 오른쪽으로 넘기면 관심 있음, 왼쪽은 관심 없음');
  const first = card(page, 1);
  await expect(first.locator('.pick-title')).toHaveCSS('font-size', '16px');
  // The board and date go under the title, which keeps the card's width.
  const title = (await first.locator('.pick-title').boundingBox())!;
  const meta = (await first.locator('.pick-meta').boundingBox())!;
  expect(meta.y).toBeGreaterThanOrEqual(title.y + title.height - 1);
  const excerpt = first.locator('.pick-excerpt');
  await expect(excerpt).toHaveText(bodies[0]);
  await expect(excerpt).toHaveCSS('-webkit-line-clamp', '3');
  expect(await excerpt.evaluate((element) => Math.round(element.getBoundingClientRect().height / parseFloat(getComputedStyle(element).lineHeight)))).toBe(3);
  // Without a body there is no summary line.
  await expect(card(page, 2).locator('.pick-excerpt')).toHaveCount(0);
  for (const name of ['관심 있어요', '관심 없어요'] as const) {
    const box = (await button(page, 1, name).boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(43.5);
    expect(box.width).toBeGreaterThanOrEqual(43.5);
  }
  // The page keeps its vertical scroll and pinch: only a sideways drag is the card's.
  await expect(first.locator('.pick-face')).toHaveCSS('touch-action', 'pan-y pinch-zoom');
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
});

test('swiping a card right sends 관심 있어요 once, left 관심 없어요 once', async ({ page }) => {
  await open(page);
  const finger = await swipe(page, card(page, 1), 200, { lift: false });
  await expect(card(page, 1).locator('.pick-reveal')).toHaveText('관심 있음');
  await expect(card(page, 1).locator('.pick-reveal')).toHaveClass(/armed/);
  expect(await moved(card(page, 1))).not.toBe('none');
  await finger.up();
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByText('‘한국어 공지 01’ 관심 있음으로 표시했습니다.')).toHaveAttribute('role', 'status');
  await expect.poll(() => moved(card(page, 1))).toBe('none');

  await swipe(page, card(page, 3), -200);
  await expect(button(page, 3, '관심 없어요')).toHaveAttribute('aria-pressed', 'true');
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 1, feedback: 'interested' }, { documentId: 3, feedback: 'not_interested' }]);
  // A swipe opens nothing.
  await expect(page.locator('.archive-reader')).toHaveCount(0);
});

test('lifted before the threshold, the card goes back and nothing is sent', async ({ page }) => {
  await open(page);
  await swipe(page, card(page, 1), 60, { hold: 150 });
  await swipe(page, card(page, 3), -60, { hold: 150 });
  await expect.poll(() => moved(card(page, 1))).toBe('none');
  await expect(cards(page).locator('.pick-reveal')).toHaveCount(0);
  expect(await calls(page)).toEqual([]);
  await expect(page.locator('.archive-reader')).toHaveCount(0);
});

test('a quick flick past 32 px commits below the threshold', async ({ page }) => {
  await open(page);
  // 80 px in two moves without a pause, short of this card's 114 px threshold: Chromium takes each
  // touch in a few milliseconds, so the release is far above 0.5 px/ms.
  await swipe(page, card(page, 1), 80, { steps: 2 });
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 1, feedback: 'interested' }]);
});

test('a flick is timed by when the finger moved, not by when a busy page handled it', async ({ page }) => {
  await open(page);
  // On the emulator (Z10) a flick once read too slow to commit: the page handles each touch some time after it happened.
  // Here the touches say a fast flick happened (80 px in 80 ms, short of the 114 px threshold) while the page gets them
  // 150 ms apart: the speed comes from the events' own times, as the finger made them.
  const box = (await card(page, 1).locator('.pick-face').boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + Math.min(box.height / 2, 60);
  const cdp = await page.context().newCDPSession(page);
  const start = Date.now() / 1000;
  const touch = (type: string, dx: number | null, at: number) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: dx === null ? [] : [{ x: x + dx, y, id: 1 }], timestamp: start + at / 1000 });
  await touch('touchStart', 0, 0);
  for (const [index, dx] of [20, 40, 60, 80].entries()) {
    await page.waitForTimeout(150);
    await touch('touchMove', dx, (index + 1) * 20);
  }
  await page.waitForTimeout(150);
  await touch('touchEnd', null, 80);
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 1, feedback: 'interested' }]);
});

test('a vertical swipe scrolls the page and is not a swipe of the card', async ({ page }) => {
  await open(page);
  const before = (await card(page, 3).boundingBox())!;
  const finger = await swipe(page, card(page, 3), 24, { dy: -260, steps: 16, lift: false });
  expect(await moved(card(page, 3))).toBe('none');
  await expect(cards(page).locator('.pick-reveal')).toHaveCount(0);
  await finger.up();
  await expect.poll(async () => (await card(page, 3).boundingBox())!.y).toBeLessThan(before.y - 100);
  expect(await calls(page)).toEqual([]);
  await expect(page.locator('.archive-reader')).toHaveCount(0);
});

test('a tap opens the notice, on the title or the summary', async ({ page }) => {
  await open(page);
  const excerpt = (await card(page, 1).locator('.pick-excerpt').boundingBox())!;
  await page.touchscreen.tap(excerpt.x + 60, excerpt.y + excerpt.height / 2);
  await expect(page.locator('.reader-header')).toBeVisible();
  expect(await calls(page)).toEqual([]);
});

test('a swipe from the screen\'s edge is left to Android\'s back gesture', async ({ page }) => {
  await open(page);
  const box = (await card(page, 1).boundingBox())!;
  expect(box.x).toBeLessThan(EDGE_GUARD);
  await swipe(page, card(page, 1), 220, { fromX: EDGE_GUARD - 8 });
  const right = page.viewportSize()!.width - EDGE_GUARD + 8;
  await swipe(page, card(page, 3), -220, { fromX: right });
  await expect(cards(page).locator('.pick-reveal')).toHaveCount(0);
  expect(await calls(page)).toEqual([]);
  // A finger just inside the guard swipes as usual.
  await swipe(page, card(page, 1), 220, { fromX: EDGE_GUARD + 8 });
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 1, feedback: 'interested' }]);
});

test('the buttons set the same feedback on the phone, and a swipe on a button is the swipe\'s', async ({ page }) => {
  await open(page);
  const pressed = (await button(page, 2, '관심 없어요').boundingBox())!;
  await page.touchscreen.tap(pressed.x + pressed.width / 2, pressed.y + pressed.height / 2);
  await expect(button(page, 2, '관심 없어요')).toHaveAttribute('aria-pressed', 'true');
  // The buttons say it through aria-pressed; the status line is the swipe's.
  await expect(page.getByText(/표시했습니다/)).toHaveCount(0);
  // A swipe that starts on 관심 없어요 moves the card and does not press the button.
  const start = (await button(page, 3, '관심 없어요').boundingBox())!;
  const finger = await Finger.on(page);
  const x = start.x + start.width / 2;
  const y = start.y + start.height / 2;
  await finger.down(x, y);
  for (let step = 1; step <= 12; step++) await finger.move(x + step * 18, y);
  await finger.up();
  await expect(button(page, 3, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  await expect(button(page, 3, '관심 없어요')).toHaveAttribute('aria-pressed', 'false');
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 2, feedback: 'not_interested' }, { documentId: 3, feedback: 'interested' }]);
});
