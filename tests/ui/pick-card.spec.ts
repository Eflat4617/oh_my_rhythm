import { expect, test, type Locator, type Page } from '@playwright/test';
import { mockDesktop, type FixtureOptions } from './fixture';
import { EDGE_GUARD, FLICK_DISTANCE, SWIPE_SLOP, feedbackSaid, pickExcerpt, releaseVelocity, sideFeedback, sideLabel, swipeArmed, swipeIntent, swipeOffset, swipeRelease, swipeThreshold } from '../../src/lib/pick-card';

// 나를 위한 소식's cards on the desktop (task F1, DECISIONS U37), over mocked IPC: each pick is a
// card with the start of its body, and dragging it sideways with the mouse sets the feedback its
// buttons set (right 관심 있어요, left 관심 없어요). The buttons stay the main way on the desktop.
// The phone's touch is tested in pick-card.phone.spec.ts.

interface FixtureCall { command: string; args: Record<string, unknown> }
const calls = async (page: Page) => (await page.evaluate(() => (window as unknown as { __fixture: { calls: FixtureCall[] } }).__fixture.calls))
  .filter((call) => call.command === 'personalization_set_feedback');
const bodies = [
  '2026학년도 2학기 교내 장학금 신청을 아래와 같이 안내합니다. 신청 기간은 12월 1일부터 12월 5일까지이며, 신청서와 성적증명서를 학생지원팀에 제출해 주세요. 자세한 자격 요건은 첨부 파일을 확인하시기 바랍니다.',
  '',
  '겨울방학 현장실습에 참여할 학생을 모집합니다.',
];

async function open(page: Page, options: FixtureOptions = {}) {
  await mockDesktop(page, { count: 3, sourceList: [{ id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true }], extensions: { recommendations: true }, ...options });
  await page.addInitScript((bodies) => {
    (window as any).__fixture.entries.forEach((entry: { snippet: string }, index: number) => { entry.snippet = bodies[index] ?? entry.snippet; });
  }, bodies);
  await page.goto('/');
  await expect(cards(page)).toHaveCount(3);
}
const picks = (page: Page) => page.getByRole('region', { name: '오늘의 추천', exact: true });
const cards = (page: Page) => picks(page).locator('.pick-card');
const card = (page: Page, n: number) => cards(page).filter({ has: page.getByRole('button', { name: new RegExp(`^한국어 공지 0${n} `) }) });
const button = (page: Page, n: number, name: '관심 있어요' | '관심 없어요') => page.getByRole('group', { name: `한국어 공지 0${n} 추천 피드백`, exact: true }).getByRole('button', { name, exact: true });

/**
 * Presses the mouse on a card's middle and moves it by (dx, dy) in steps; `hold` waits before letting
 * go, so the release has no speed (no flick). Returns where it pressed.
 */
async function drag(page: Page, target: Locator, dx: number, { dy = 0, steps = 12, hold = 0, release = true } = {}) {
  const box = (await target.locator('.pick-face').boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let step = 1; step <= steps; step++) await page.mouse.move(x + (dx * step) / steps, y + (dy * step) / steps);
  if (hold) await page.waitForTimeout(hold);
  if (release) await page.mouse.up();
  return { x, y };
}
const moved = (target: Locator) => target.locator('.pick-face').evaluate((face) => getComputedStyle(face).transform);

test('the rules of a swipe: the slop, the threshold, a flick and what each side sets', () => {
  // Under the slop a press stays a press; past it, only a clearly sideways move is a swipe.
  expect(swipeIntent(SWIPE_SLOP - 1, SWIPE_SLOP - 1)).toBe('press');
  expect(swipeIntent(SWIPE_SLOP, 0)).toBe('swipe');
  expect(swipeIntent(-30, 20)).toBe('swipe');
  expect(swipeIntent(12, 11)).toBe('other');
  expect(swipeIntent(2, SWIPE_SLOP)).toBe('other');
  // 30% of the card, from 64 to 120 px.
  expect(swipeThreshold(150)).toBe(64);
  expect(swipeThreshold(300)).toBe(90);
  expect(swipeThreshold(900)).toBe(120);
  expect(swipeArmed(89, 300)).toBe(false);
  expect(swipeArmed(-90, 300)).toBe(true);
  // The card follows the pointer to the threshold, then a third as far.
  expect(swipeOffset(60, 300)).toBe(60);
  expect(swipeOffset(-150, 300)).toBe(-110);
  // Released: past the threshold, or flicked, unless flicked back.
  expect(swipeRelease(90, 0, 300)).toBe('interested');
  expect(swipeRelease(-90, 0, 300)).toBe('not_interested');
  expect(swipeRelease(89, 0, 300)).toBeNull();
  expect(swipeRelease(FLICK_DISTANCE, 0.5, 300)).toBe('interested');
  expect(swipeRelease(-FLICK_DISTANCE, -0.6, 300)).toBe('not_interested');
  expect(swipeRelease(FLICK_DISTANCE - 1, 2, 300)).toBeNull();
  expect(swipeRelease(100, -0.5, 300)).toBeNull();
  expect(swipeRelease(0, 3, 300)).toBeNull();
  expect(releaseVelocity([{ t: 0, x: 0 }, { t: 50, x: 40 }, { t: 100, x: 80 }])).toBeCloseTo(0.8);
  expect(releaseVelocity([{ t: 0, x: 0 }, { t: 300, x: 80 }])).toBe(0);
  // A side sets what its button sets: the side, or none when the card has it, and the words say which.
  expect(sideFeedback('interested', null)).toBe('interested');
  expect(sideFeedback('interested', 'not_interested')).toBe('interested');
  expect(sideFeedback('interested', 'interested')).toBeNull();
  expect(sideFeedback('not_interested', 'not_interested')).toBeNull();
  expect(sideLabel('interested', null)).toBe('관심 있음');
  expect(sideLabel('not_interested', 'interested')).toBe('관심 없음');
  expect(sideLabel('interested', 'interested')).toBe('관심 있음 취소');
  expect(sideLabel('not_interested', 'not_interested')).toBe('관심 없음 취소');
  expect(feedbackSaid('공지', null)).toBe('‘공지’ 관심 표시를 취소했습니다.');
  expect(EDGE_GUARD).toBeGreaterThanOrEqual(24);
});

test('a pick\'s summary is the start of its stored body text, folded, without a repeated title', () => {
  expect(pickExcerpt('  첫 줄\n\n  둘째   줄 ', '제목')).toBe('첫 줄 둘째 줄');
  expect(pickExcerpt('장학금 안내 : 신청 기간은', '장학금  안내')).toBe('신청 기간은');
  expect(pickExcerpt('장학금 안내', '장학금 안내')).toBe('');
  expect(pickExcerpt('', '제목')).toBe('');
  expect(pickExcerpt(' \n ', '제목')).toBe('');
  // The payload holds the first 320 characters; a cut one ends in an ellipsis.
  expect(pickExcerpt('가'.repeat(320), '제목')).toBe(`${'가'.repeat(320)}…`);
  expect(pickExcerpt('가'.repeat(319), '제목')).toBe('가'.repeat(319));
  // Text stays text: markup in a body's text is shown as written, never as HTML.
  expect(pickExcerpt('<b>굵게</b>', '제목')).toBe('<b>굵게</b>');
});

test('each card holds the start of its body; a notice stored without one has no summary line', async ({ page }) => {
  await open(page);
  await expect(picks(page).locator('.pane-note.pick-hint')).toHaveText('카드를 오른쪽으로 끌면 관심 있음, 왼쪽은 관심 없음');
  const first = card(page, 1).locator('.pick-excerpt');
  await expect(first).toHaveText(bodies[0]);
  // Two lines at most, cut with an ellipsis.
  await expect(first).toHaveCSS('-webkit-line-clamp', '2');
  const lines = await first.evaluate((element) => Math.round(element.getBoundingClientRect().height / parseFloat(getComputedStyle(element).lineHeight)));
  expect(lines).toBe(2);
  await expect(card(page, 2).locator('.pick-excerpt')).toHaveCount(0);
  await expect(card(page, 3).locator('.pick-excerpt')).toHaveText(bodies[2]);
  // The title line is as it was: the read state, the board and the date are the button's name.
  await expect(card(page, 2).locator('.pick-open')).toHaveAccessibleName(/^한국어 공지 02 읽지 않음 소프트웨어융합대학 소식 \d+월 \d+일$/);
  // The excerpt is text, and markup inside a body's text never renders.
  await page.evaluate(() => {
    const fixture = (window as any).__fixture;
    fixture.entries[1].snippet = '<img src=x onerror="window.__injected=1">본문';
  });
  await drag(page, card(page, 1), 200);
  await expect(card(page, 2).locator('.pick-excerpt')).toHaveText('<img src=x onerror="window.__injected=1">본문');
  await expect(card(page, 2).locator('.pick-excerpt img')).toHaveCount(0);
  expect(await page.evaluate(() => (window as any).__injected)).toBeUndefined();
});

test('dragging a card right past the threshold is 관심 있어요, left is 관심 없어요, once each', async ({ page }) => {
  await open(page);
  // While dragging, the side shows its words behind the card, which follows the mouse.
  const start = await drag(page, card(page, 1), 60, { release: false });
  const reveal = card(page, 1).locator('.pick-reveal');
  await expect(reveal).toHaveText('관심 있음');
  await expect(reveal).not.toHaveClass(/armed/);
  expect(await moved(card(page, 1))).not.toBe('none');
  // Past the threshold (120 px on this card) the words light up: letting go now commits.
  await page.mouse.move(start.x + 200, start.y, { steps: 8 });
  await expect(reveal).toHaveClass(/armed/);
  await page.mouse.up();
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  await expect(card(page, 1).locator('.pick-feedback')).toHaveText('관심');
  await expect(page.getByText('‘한국어 공지 01’ 관심 있음으로 표시했습니다.')).toHaveAttribute('role', 'status');
  // The card glides back and the words go.
  await expect(reveal).toHaveCount(0);
  await expect.poll(() => moved(card(page, 1))).toBe('none');

  await drag(page, card(page, 3), -200);
  await expect(button(page, 3, '관심 없어요')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByText('‘한국어 공지 03’ 관심 없음으로 표시했습니다.')).toBeAttached();
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 1, feedback: 'interested' }, { documentId: 3, feedback: 'not_interested' }]);
  // A swipe opens nothing.
  await expect(page.locator('.archive-reader')).toHaveCount(0);
});

test('let go before the threshold, the card goes back and nothing is sent', async ({ page }) => {
  await open(page);
  // Well past the slop, short of the threshold, and still before letting go (no flick).
  await drag(page, card(page, 1), 50, { hold: 150 });
  await drag(page, card(page, 2), -50, { hold: 150 });
  await expect.poll(() => moved(card(page, 1))).toBe('none');
  await expect(card(page, 1).locator('.pick-reveal')).toHaveCount(0);
  expect(await calls(page)).toEqual([]);
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('.archive-reader')).toHaveCount(0);
});

test('a vertical drag is not a swipe', async ({ page }) => {
  await open(page);
  await drag(page, card(page, 1), 14, { dy: 160, release: false });
  await expect(card(page, 1).locator('.pick-reveal')).toHaveCount(0);
  expect(await moved(card(page, 1))).toBe('none');
  await page.mouse.up();
  expect(await calls(page)).toEqual([]);
});

test('a click opens the notice; a press that moves less than the slop is still a click', async ({ page }) => {
  await open(page);
  // Anywhere on the card opens it, its summary too.
  const excerpt = (await card(page, 1).locator('.pick-excerpt').boundingBox())!;
  await page.mouse.click(excerpt.x + 40, excerpt.y + excerpt.height / 2);
  await expect(page.locator('.reader-header')).toBeVisible();
  await page.getByRole('button', { name: /목록으로 돌아가기/ }).click();
  await expect(page.locator('.archive-reader')).toHaveCount(0);
  await drag(page, card(page, 2), SWIPE_SLOP - 4, { steps: 2 });
  await expect(page.locator('.reader-header')).toBeVisible();
  expect(await calls(page)).toEqual([]);
});

test('the buttons and the keyboard set the same feedback a swipe does', async ({ page }) => {
  await open(page);
  await button(page, 1, '관심 있어요').focus();
  await page.keyboard.press('Enter');
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  await button(page, 2, '관심 없어요').focus();
  await page.keyboard.press('Space');
  await expect(button(page, 2, '관심 없어요')).toHaveAttribute('aria-pressed', 'true');
  await button(page, 3, '관심 있어요').click();
  await expect(button(page, 3, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  // The buttons announce through aria-pressed; the status line is the swipe's.
  await expect(page.getByText(/표시했습니다/)).toHaveCount(0);
  expect((await calls(page)).map((call) => call.args)).toEqual([
    { documentId: 1, feedback: 'interested' }, { documentId: 2, feedback: 'not_interested' }, { documentId: 3, feedback: 'interested' },
  ]);
});

test('swiping a card to the side it already has clears it, as its button does, and the words say so first', async ({ page }) => {
  await open(page);
  await drag(page, card(page, 1), 200);
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  await drag(page, card(page, 1), 200, { release: false });
  await expect(card(page, 1).locator('.pick-reveal')).toHaveText('관심 있음 취소');
  await page.mouse.up();
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'false');
  await expect(page.getByText('‘한국어 공지 01’ 관심 표시를 취소했습니다.')).toBeAttached();
  // The other side replaces it, as 관심 없어요 would.
  await drag(page, card(page, 1), 200);
  await drag(page, card(page, 1), -200, { release: false });
  await expect(card(page, 1).locator('.pick-reveal')).toHaveText('관심 없음');
  await page.mouse.up();
  await expect(button(page, 1, '관심 없어요')).toHaveAttribute('aria-pressed', 'true');
  expect((await calls(page)).map((call) => call.args.feedback)).toEqual(['interested', null, 'interested', 'not_interested']);
});

test('under reduced motion the card stays put, shows the side as a tag and still takes the swipe', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await open(page);
  await drag(page, card(page, 2), -200, { release: false });
  expect(await moved(card(page, 2))).toBe('none');
  const tag = card(page, 2).locator('.pick-reveal');
  await expect(tag).toHaveText('관심 없음');
  await expect(tag).toHaveClass(/armed/);
  await expect(tag).toBeVisible();
  await page.mouse.up();
  await expect(tag).toHaveCount(0);
  await expect(button(page, 2, '관심 없어요')).toHaveAttribute('aria-pressed', 'true');
  expect((await calls(page)).map((call) => call.args)).toEqual([{ documentId: 2, feedback: 'not_interested' }]);
});

test('while a card\'s feedback is being written its swipe waits, as its buttons do', async ({ page }) => {
  await open(page, { feedbackWriteDelay: 800 });
  await drag(page, card(page, 1), 200);
  await expect(button(page, 1, '관심 있어요')).toBeDisabled();
  await drag(page, card(page, 1), -200, { release: false });
  await expect(card(page, 1).locator('.pick-reveal')).toHaveCount(0);
  expect(await moved(card(page, 1))).toBe('none');
  await page.mouse.up();
  // The drag was no click either: the notice stays closed.
  await expect(page.locator('.archive-reader')).toHaveCount(0);
  await expect(button(page, 1, '관심 있어요')).toHaveAttribute('aria-pressed', 'true');
  await expect(button(page, 1, '관심 있어요')).toBeEnabled();
  expect((await calls(page)).map((call) => call.args.feedback)).toEqual(['interested']);
});
