import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockPlanner, plannerAvailability, plannerBlock, plannerPlanState, plannerReplanProposal, plannerSession, plannerTask } from './planner-fixture';
import { backListening, mockBackButton, pressBack } from './phone-fixture';
import { expectSheet, footBottom } from './sheet-fixture';
import type { PlannerBlock, PlannerPlan, PlannerTask } from '../../src/lib/types';

// 오늘 on the phone (PHASE6-PLAN §2.1, task C28) in Android's WebView, over mocked IPC: 오늘의 블록
// heads the one column above 나를 위한 소식 and 앞으로 7일, its rows and actions are large enough to
// tap, and 줄이기·옮기기 open as a full-screen sheet that the back button closes. The real WebView is
// checked on the emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul, the owner's zone.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
const at = (time: string, date = '2026-11-24') => new Date(`${date}T${time}:00+09:00`).toISOString();
const PLAN = id(0xd1);
const block = (n: number, taskId: string, start: string, end: string, overrides: Partial<PlannerBlock> = {}) =>
  ({ ...plannerBlock({ id: id(n), plan_version_id: id(0xd2), task_id: taskId, start_at: start, end_at: end, ...overrides }), plan_id: PLAN });
const plan = (taskIds: string[]): PlannerPlan => ({
  id: PLAN, scope: { task_ids: taskIds }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
  horizon: { start: at('09:00'), end: at('23:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 4,
  created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z',
});
const hours = plannerAvailability({
  rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })),
  prefs: { ...plannerAvailability().prefs, max_daily_focus_min: 480 },
});

const research = task(1, '자료 조사', { due_at: at('17:45'), splittable: true });
const draft = task(2, '초안 쓰기', { due_at: at('18:00', '2026-11-26') });
const day = [
  block(0xb1, research.id, at('09:00'), at('10:00'), { status: 'done', version: 2 }),
  block(0xb2, draft.id, at('11:00'), at('12:30'), { locked: true, version: 2 }),
  block(0xb3, research.id, at('14:00'), at('17:00')),
  block(0xb4, draft.id, at('17:30'), at('18:00')),
];
const board = { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true };

const pane = (page: Page) => page.getByRole('region', { name: '오늘의 블록', exact: true });
const rows = (page: Page) => pane(page).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
const row = (page: Page, n: number) => page.locator(`#today-block-row-${id(n)}`);
const popover = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
const sheet = (page: Page, name: string) => page.getByRole('dialog', { name, exact: true });
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });

async function open(page: Page, options: { extensions?: Record<string, boolean>; replan?: boolean; sessions?: ReturnType<typeof plannerSession>[] } = {}) {
  await mockDesktop(page, { count: 4, sourceList: [board], extensions: options.extensions ?? { planner: true, recommendations: true, week: true } });
  await mockBackButton(page);
  await mockPlanner(page, {
    tasks: [research, draft], availability: hours, plans: [plan([research.id, draft.id])], blocks: day, sessions: options.sessions ?? [],
    replanProposals: options.replan ? [plannerReplanProposal()] : [],
  });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await expect(rows(page)).toHaveCount(3);
}

// The page's second-level headings in document order, outside the shell's sheets.
const headings = (page: Page) => page.locator('main h2:not(.pane-title)').evaluateAll((list) => list.map((heading) => heading.textContent?.trim()));
// Boxes smaller than 44 px either way, by name (half a pixel of rounding is the layout's, not a smaller box).
const small = (page: Page, selector: string, least = 44) => page.locator(selector).evaluateAll((elements, least) => elements
  .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
  .filter(({ box }) => box.width < least - 0.5 || box.height < least - 0.5)
  .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`), least);
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);

test('오늘의 블록 heads the one column, above 나를 위한 소식 and 앞으로 7일', async ({ page }) => {
  await open(page);
  await expect.poll(() => headings(page)).toEqual(['오늘의 블록', '나를 위한 소식', '앞으로 7일']);
  // The blocks left the week pane: the pane holds the week alone, and the blocks come first on the page.
  const week = page.getByRole('complementary', { name: '앞으로 7일', exact: true });
  await expect(week.getByRole('heading', { level: 2 })).toHaveText(['앞으로 7일']);
  await expect(week.getByRole('region', { name: '오늘의 블록' })).toHaveCount(0);
  const blocks = (await pane(page).boundingBox())!;
  const picks = (await page.getByRole('region', { name: '오늘의 추천', exact: true }).boundingBox())!;
  const days = (await week.boundingBox())!;
  expect(blocks.y + blocks.height).toBeLessThanOrEqual(picks.y);
  expect(picks.y + picks.height).toBeLessThanOrEqual(days.y);
  expect(await wide(page)).toBeLessThanOrEqual(0);

  // Without 앞으로 7일 there is no week pane at all; the blocks still come first.
  await open(page, { extensions: { planner: true, recommendations: true, week: false } });
  await expect.poll(() => headings(page)).toEqual(['오늘의 블록', '나를 위한 소식']);
  await expect(page.getByRole('complementary')).toHaveCount(0);
});

test('a block\'s row and its actions are large enough to tap', async ({ page }) => {
  await open(page, { replan: true });
  await expect(rows(page).first().locator('.event-title')).toHaveCSS('font-size', '16px');
  expect(await small(page, '.today-blocks > li > button', 52)).toEqual([]);
  expect(await small(page, '.today-plan .pane-heading button, .replan-line')).toEqual([]);
  await row(page, 0xb3).click();
  const actions = popover(page, '자료 조사 블록');
  await expect(actions.getByRole('button')).toHaveText(['집중 시작', '잠그기', '줄이기', '옮기기']);
  expect(await small(page, `#today-block-${id(0xb3)} .popover-actions .button`)).toEqual([]);
  // The popover stays on the screen, and the back button closes it with the focus on its row.
  const box = (await actions.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  expect(await pressBack(page)).toBe('app');
  await expect(actions).toBeHidden();
  await expect(row(page, 0xb3)).toBeFocused();
  // The week's rows are as easy to reach.
  expect(await small(page, '.week-pane .event')).toEqual([]);
});

test('줄이기 opens as the shared full-screen sheet: 닫기 on top, the main buttons at the bottom', async ({ page }) => {
  await open(page);
  // The system bars' insets, as env() or the Android side gives them.
  await page.evaluate(() => {
    document.documentElement.style.setProperty('--safe-top', '40px');
    document.documentElement.style.setProperty('--safe-bottom', '48px');
  });
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '줄이기' }).click();
  const dialog = sheet(page, '블록 줄이기');
  // The sheet every dialog is on the phone (app.css .sheet): the whole screen, 닫기 on top as the only one.
  await expectSheet(page, dialog);
  const viewport = page.viewportSize()!;
  await expect(dialog.getByRole('combobox', { name: '줄인 뒤 길이' })).toBeFocused();

  // 닫기 sits in the title bar, clear of the status bar; the sheet has no other.
  const close = dialog.getByRole('button', { name: '닫기', exact: true });
  await expect(close).toHaveCount(1);
  const head = (await dialog.locator('.proposal-head').boundingBox())!;
  const closeBox = (await close.boundingBox())!;
  expect(closeBox.y).toBeGreaterThanOrEqual(40);
  expect(closeBox.y).toBeGreaterThanOrEqual(head.y);
  expect(closeBox.y + closeBox.height).toBeLessThanOrEqual(head.y + head.height);
  // It keeps to the screen at the trailing edge, and the sheet does not scroll sideways.
  expect(closeBox.x + closeBox.width).toBeLessThanOrEqual(viewport.width);
  expect(closeBox.x + closeBox.width).toBeGreaterThan(viewport.width - 16);
  expect(await dialog.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0);
  // 미리 보기 is the width of the sheet at the bottom, above the navigation bar.
  const preview = dialog.getByRole('button', { name: '미리 보기', exact: true });
  const previewBox = (await preview.boundingBox())!;
  expect(previewBox.height).toBeGreaterThanOrEqual(44);
  expect(previewBox.width).toBeGreaterThan(viewport.width - 40);
  expect(previewBox.y + previewBox.height).toBeLessThanOrEqual(viewport.height - 48);
  expect(previewBox.y + previewBox.height).toBeGreaterThan(viewport.height - 48 - 24);
  expect(await footBottom(dialog)).toBe(viewport.height);
  expect(await small(page, '.today-proposal :is(button, select):visible')).toEqual([]);

  await dialog.getByRole('combobox', { name: '줄인 뒤 길이' }).selectOption({ label: '1시간 30분 · 1시간 30분 줄임' });
  await preview.click();
  await expect(dialog.getByRole('heading', { name: '바뀌는 내용을 확인해 주세요' })).toBeFocused();
  const approve = dialog.getByRole('button', { name: '이대로 확정', exact: true });
  const again = dialog.getByRole('button', { name: '다시 고르기', exact: true });
  // The two buttons share the bottom row; 이대로 확정 is on the thumb's side.
  const [approveBox, againBox] = [(await approve.boundingBox())!, (await again.boundingBox())!];
  expect(approveBox.y).toBe(againBox.y);
  expect(approveBox.x).toBeGreaterThan(againBox.x);
  expect(approveBox.height).toBeGreaterThanOrEqual(44);
  await expectSheet(page, dialog);
  await approve.click();
  await expect(dialog).toHaveCount(0);
  await expect(pane(page).getByRole('status')).toHaveText('‘자료 조사’ 블록을 1시간 30분으로 줄였습니다.');
  expect((await plannerPlanState(page)).plans[0].version).toBe(5);
});

test('the back button closes the 옮기기 sheet the way 닫기 does, without a change', async ({ page }) => {
  await open(page);
  await row(page, 0xb4).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '옮기기' }).click();
  const dialog = sheet(page, '블록 옮기기');
  await expect(dialog).toBeVisible();
  await expect.poll(() => backListening(page)).toBe(true);
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  await expect(row(page, 0xb4)).toBeFocused();
  await expect(title(page)).toHaveText('오늘');
  expect((await plannerPlanState(page)).plans[0].version).toBe(4);

  // 닫기 in the title bar does the same.
  await row(page, 0xb4).click();
  await popover(page, '초안 쓰기 블록').getByRole('button', { name: '옮기기' }).click();
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(row(page, 0xb4)).toBeFocused();
  // On 오늘 with nothing open the press is Android's.
  await expect.poll(() => backListening(page)).toBe(false);
  expect(await pressBack(page)).toBe('android');
});

test('a pending 다시 맞추기 proposal opens from its line, and back closes it with the focus on the line', async ({ page }) => {
  await open(page, { replan: true });
  const line = pane(page).getByRole('list', { name: '대기 중인 다시 맞추기 제안', exact: true }).getByRole('button');
  await expect(line).toHaveCount(1);
  await expect(line).toHaveCSS('font-size', '14px');
  await line.click();
  const dialog = page.getByRole('dialog', { name: '다시 맞추기 제안', exact: true });
  await expect(dialog).toBeVisible();
  expect(await wide(page)).toBeLessThanOrEqual(0);
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  await expect(line).toBeFocused();
});

test('the block being focused opens 집중 from its row', async ({ page }) => {
  const session = plannerSession({ id: id(0xf1), task_id: research.id, task_title: research.title, block_id: id(0xb3), state: 'paused', focused_sec: 600, started_at: at('09:30') });
  await open(page, { sessions: [session] });
  await expect(row(page, 0xb3).locator('.event-meta')).toHaveText('집중 일시정지 · 3시간');
  await row(page, 0xb3).click();
  await popover(page, '자료 조사 블록').getByRole('button', { name: '집중 화면 열기' }).click();
  await expect(title(page)).toHaveText('집중');
  await expect(tabs(page).getByRole('button', { name: '더 보기', exact: true })).toHaveAttribute('aria-current', 'true');
});
