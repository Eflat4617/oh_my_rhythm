import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockPlanner, plannerCommitment, plannerTerm } from './planner-fixture';
import { mockBackButton, pressBack, settled } from './phone-fixture';
import type { PlannerOverviewWeek } from '../../src/lib/types';

// 학기 보기 on the phone (PHASE6-PLAN §2.1, task C30) in Android's WebView, over mocked IPC: the
// narrow layout at any width, each week's name, bar and words stacked in one row large enough to
// tap, the type two steps up, the term's controls a thumb's size and nothing wider than the phone.
// The real WebView is checked on the emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul, the
// 13주차 of a term from 2026-09-01 to 12-21.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
const at = (time: string, date: string) => new Date(date + 'T' + time + ':00+09:00').toISOString();
const term = plannerTerm();
// An exam on Thursday 12-03, the 14주차.
const exam = plannerCommitment({ id: id(0xd401), title: '자료구조', kind: 'exam', term_id: term.id, start_at: at('10:00', '2026-12-03'), end_at: at('12:00', '2026-12-03') });
const overviewWeeks: Record<string, Partial<PlannerOverviewWeek>> = {
  '2026-11-16': { done_min: 180 },
  '2026-11-23': { open_min: 600, available_min: 480, planned_min: 300, remaining_min: 200, done_min: 60, notice_deadline_count: 1 },
  '2026-11-30': { planned_min: 600, remaining_min: 420, assignment_count: 2 },
};

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const views = (page: Page) => page.getByRole('group', { name: '캘린더 보기', exact: true });
const weeks = (page: Page) => page.getByRole('list', { name: '주별 부하', exact: true }).locator(':scope > li');
const week = (page: Page, monday: string) => page.locator(`#term-week-${monday}`);
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
async function small(page: Page, selector: string, least = 44) {
  const controls = page.locator(selector);
  await settled(controls);
  return controls.evaluateAll((elements, least) => elements
    .filter((element) => element.getClientRects().length)
    .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
    .filter(({ box }) => box.width < least || box.height < least)
    .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`), least);
}

async function open(page: Page) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { semester: true, terms: [term], commitments: [exam], overviewWeeks });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '캘린더', exact: true }).click();
  await views(page).getByRole('button', { name: '학기', exact: true }).click();
  await expect(weeks(page).first()).toBeVisible();
}

test('학기 stacks each week\'s name, bar and words in a row large enough to tap', async ({ page }) => {
  await open(page);
  await expect(page.getByRole('heading', { level: 2, name: '2026년 2학기' })).toHaveCSS('font-size', '19px');
  const now = week(page, '2026-11-23');
  await expect(now.locator('.term-week-name')).toHaveText('13주차 11월 23일–29일 이번 주');
  // Name, then the bar, then the words, each the row's width.
  const [name, meter, summary] = await Promise.all(['.term-week-name', '.term-meter', '.term-week-summary'].map(async (part) => (await now.locator(part).boundingBox())!));
  const row = (await now.boundingBox())!;
  expect(meter.y).toBeGreaterThanOrEqual(name.y + name.height);
  expect(summary.y).toBeGreaterThanOrEqual(meter.y + meter.height);
  for (const box of [name, meter, summary]) expect(box.width).toBeGreaterThan(row.width - 24);
  await expect(now.locator('.term-week-number')).toHaveCSS('font-size', '16px');
  await expect(now.locator('.term-week-load')).toHaveCSS('font-size', '15px');
  await expect(now.locator('.term-week-detail').first()).toHaveCSS('font-size', '13px');
  expect(await small(page, '.term-week-open', 52)).toEqual([]);
  // The term's controls and the buttons among the weeks.
  expect(await small(page, '.term-pick, .term-nav .segmented button, .term-toggle, .term-past-toggle, .term-week-exams .text-button')).toEqual([]);
  await expect(page.getByRole('list', { name: '14주차 시험 준비', exact: true }).getByRole('button')).toHaveText('자료구조 시험 준비');
  // The select and 달 | 학기 share a row under the title.
  const pick = (await page.getByRole('combobox', { name: '학기', exact: true }).boundingBox())!;
  const switcher = (await views(page).boundingBox())!;
  expect(Math.abs(pick.y + pick.height / 2 - (switcher.y + switcher.height / 2))).toBeLessThan(2);
  expect(await wide(page)).toBeLessThanOrEqual(0);

  // The past weeks unfold as on the desktop, as wide.
  await page.getByRole('button', { name: '지난 주 12개 보기', exact: true }).click();
  await expect(weeks(page)).toHaveCount(17);
  await expect(week(page, '2026-11-16').locator('.term-meter')).toBeHidden();
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

test('a tapped week opens the month on it, and back goes to 오늘', async ({ page }) => {
  await open(page);
  await week(page, '2026-11-30').click();
  await expect(page.getByRole('heading', { name: '2026년 11월' })).toBeVisible();
  await expect(page.getByRole('region', { name: /11월 30일 월요일/ })).toBeVisible();
  await expect(page.locator('[data-day="2026-11-30"]')).toBeFocused();
  await expect(views(page).getByRole('button', { name: '달', exact: true })).toHaveAttribute('aria-pressed', 'true');
  expect(await small(page, '.calendar-nav .segmented button')).toEqual([]);
  // 학기 is a view of 캘린더, not a layer of its own: back leaves the page as from the month.
  expect(await pressBack(page)).toBe('app');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
});
