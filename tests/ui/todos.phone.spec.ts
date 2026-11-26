import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockPlanner, plannerFocusState, plannerProject, plannerState, plannerTask } from './planner-fixture';
import { mockBackButton, pressBack } from './phone-fixture';
import type { PlannerTask } from '../../src/lib/types';

// 할 일 on the phone (PHASE6-PLAN §2.1, task C28) in Android's WebView, over mocked IPC: one column as
// on a narrow window, the folder chips one row that slides sideways, a row's buttons under it, every
// control at least 44 px, and the form opening in place. The real WebView is checked on the emulator
// (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const allDay = (date: string) => ({ due_at: `${date}T15:00:00.000Z`, due_all_day: true, due_date: date });
const task = (n: number, title: string, overrides: Partial<PlannerTask> = {}) => plannerTask({ id: id(n), title, ...overrides });
const folder = (n: number, title: string) => plannerProject({ id: id(0xe00 + n), title, kind: 'normal', created_at: `2026-11-1${n}T12:00:00.000Z`, updated_at: `2026-11-1${n}T12:00:00.000Z` });
const projects = [plannerProject(), folder(1, '졸업 논문'), folder(2, '동아리'), folder(3, '교환학생 준비'), folder(4, '아르바이트'), folder(5, '운동')];
const tasks = [
  task(1, '자료구조 과제 제출', { ...allDay('2026-11-24'), project_id: id(0xe01), description: '3장 연습문제까지' }),
  task(2, '발표 자료 만들기', { ...allDay('2026-11-27') }),
];

const title = (page: Page) => page.getByRole('heading', { level: 1 });
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const chips = (page: Page) => page.getByRole('group', { name: '폴더', exact: true });
const row = (page: Page, name: string) => page.locator('.planner-tasks .task').filter({ has: page.locator('.task-title', { hasText: name }) });
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
const small = (page: Page, selector: string, least = 44) => page.locator(selector).evaluateAll((elements, least) => elements
  .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
  .filter(({ box }) => box.width < least - 0.5 || box.height < least - 0.5)
  .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`), least);

async function open(page: Page) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks, projects });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '할 일', exact: true }).click();
  await expect(title(page)).toHaveText('할 일');
  await expect(row(page, '자료구조 과제 제출')).toBeVisible();
}

test('the folder chips are one row that slides sideways, out to the screen\'s edges', async ({ page }) => {
  await open(page);
  const strip = chips(page);
  const buttons = strip.getByRole('button');
  await expect(buttons).toHaveCount(projects.length + 2);
  // One row: every chip on the same line, the row wider than the screen and scrolling on its own.
  const tops = await buttons.evaluateAll((list) => list.map((button) => Math.round(button.getBoundingClientRect().top)));
  expect(new Set(tops).size).toBe(1);
  const [scroll, client] = await strip.evaluate((element) => [element.scrollWidth, element.clientWidth]);
  expect(scroll).toBeGreaterThan(client);
  const box = (await strip.boundingBox())!;
  expect(box.x).toBe(0);
  expect(box.width).toBe(page.viewportSize()!.width);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  expect(await small(page, '.folder-chips .chip')).toEqual([]);

  // The last chip slides into view and narrows the page as before.
  const last = strip.getByRole('button', { name: '운동 0', exact: true });
  await last.scrollIntoViewIfNeeded();
  await last.click();
  await expect(last).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('heading', { name: '이 폴더에 남은 할 일이 없습니다' })).toBeVisible();
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

test('a row: a 44 px check, a 16 px title and its buttons under it', async ({ page }) => {
  await open(page);
  const report = row(page, '자료구조 과제 제출');
  await expect(report.locator('.task-title')).toHaveCSS('font-size', '16px');
  const check = (await report.locator('.task-check').boundingBox())!;
  expect([check.width, check.height]).toEqual([44, 44]);
  const body = (await report.locator('.task-body').boundingBox())!;
  const buttons = report.locator('.task-buttons').getByRole('button');
  await expect(buttons).toHaveText(['집중', '노트', '계획하기', '수정', '삭제']);
  for (const button of await buttons.all()) {
    const box = (await button.boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(44);
    expect(box.y).toBeGreaterThanOrEqual(body.y + body.height - 1);
  }
  expect(await small(page, '.tasks-actions .button, .task-history summary')).toEqual([]);
  // The buttons start a focus from the row: 집중 opens the full-screen card.
  await report.getByRole('button', { name: '자료구조 과제 제출 집중 시작' }).click();
  await expect(title(page)).toHaveText('집중');
  expect((await plannerFocusState(page)).sessions).toEqual([expect.objectContaining({ task_id: id(1), state: 'active' })]);
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
});

test('the form opens in place with fields and buttons large enough to use', async ({ page }) => {
  await open(page);
  await page.getByRole('button', { name: '할 일 추가' }).click();
  const form = page.locator('.task-form');
  const name = form.getByRole('textbox', { name: '제목' });
  await expect(name).toBeFocused();
  // In the page, not a dialog.
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(name).toHaveCSS('font-size', '16px');
  expect(await small(page, '.task-form input:not([type=checkbox]), .task-form select, .task-form textarea, .task-actions .button, .task-more > summary')).toEqual([]);
  await form.locator('.task-more > summary').click();
  expect(await small(page, '.task-toggle, .task-first-add .button')).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await name.fill('도서관 책 반납');
  await form.getByRole('button', { name: '추가', exact: true }).click();
  await expect(form).toHaveCount(0);
  await expect(row(page, '도서관 책 반납')).toBeVisible();
  expect((await plannerState(page)).tasks.map((item) => item.title)).toContain('도서관 책 반납');
});

test('a reminder\'s note says the phone hands it to Android ahead, so it comes with the app closed', async ({ page }) => {
  await open(page);
  await page.getByRole('button', { name: '할 일 추가' }).click();
  const form = page.locator('.task-form');
  await form.getByRole('textbox', { name: '제목' }).fill('중간 보고서');
  await form.getByLabel('마감 날짜 (선택)').fill('2026-11-26');
  const time = form.getByRole('group', { name: '시간 (선택)', exact: true });
  await time.getByRole('button', { name: '오후', exact: true }).click();
  await time.getByRole('combobox', { name: '시', exact: true }).selectOption('6');
  await form.getByRole('combobox', { name: '알림', exact: true }).selectOption({ label: '1시간 전' });
  // The desktop sends it while Rhythm runs; the phone schedules it with the OS (DECISIONS D59, B31).
  await expect(form.getByText('알림·백그라운드에서 알림을 켜 두면 휴대폰에 미리 예약해 앱이 닫혀 있어도 보냅니다. 7일보다 먼 알림은 7일 안으로 들어온 뒤 앱이 열려 있을 때 예약합니다.', { exact: true })).toBeVisible();
  await expect(form).not.toContainText('Rhythm이 열려 있고');
});

test('editing a row opens its form in its place, and back leaves 할 일 for 오늘', async ({ page }) => {
  await open(page);
  await row(page, '발표 자료 만들기').getByRole('button', { name: '발표 자료 만들기 수정' }).click();
  // The row turns into its form where it was.
  const form = page.locator('.task:has(.task-form)');
  await expect(form).toHaveCount(1);
  await expect(page.locator('.task-list > .task').nth(1)).toHaveClass(/\btask\b/);
  await expect(page.locator('.task-list > .task').nth(1).locator('.task-form')).toBeVisible();
  await expect(form.getByRole('textbox', { name: '제목' })).toHaveValue('발표 자료 만들기');
  // 취소 and 저장 share the last row at the same width (read together, as the form slides open).
  const boxes = () => form.locator('.task-actions .button').evaluateAll((buttons) => buttons.map((button) => {
    const box = button.getBoundingClientRect();
    return [Math.round(box.y), Math.round(box.width), box.height >= 44];
  }));
  await expect.poll(async () => { const [cancel, save] = await boxes(); return cancel[0] === save[0] && cancel[1] === save[1] && cancel[2] && save[2]; }).toBe(true);
  await form.getByRole('button', { name: '취소' }).click();
  await expect(form).toHaveCount(0);
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
});
