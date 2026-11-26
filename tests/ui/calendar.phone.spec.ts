import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockPlanner, plannerCommitment } from './planner-fixture';
import { mockBackButton, settled } from './phone-fixture';
import type { CalendarTodo } from '../../src/lib/types';

// 캘린더 on the phone (PHASE6-PLAN §2.1, task C30) in Android's WebView, over mocked IPC: the month's
// grid on top, each day its number and a dot for each of its first entries, the chosen day's list
// under it, the type two steps up and the controls large enough to tap, nothing wider than the
// phone. The real WebView is checked on the emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(`${date}T${time}:00+09:00`).toISOString();
const todo = (overrides: Partial<CalendarTodo>): CalendarTodo => ({ id: id(1), title: '장학금 서류', day: '2026-11-26', time: null, memo: '', done: false, document_id: null, reminder_minutes: null, ...overrides });

// Thursday 11-26 holds four entries: an exam, an appointment, a todo and a notice's deadline.
const exam = plannerCommitment({ id: id(0xc1), title: '자료구조', kind: 'exam', start_at: at('10:00', '2026-11-26'), end_at: at('12:00', '2026-11-26') });
const meeting = plannerCommitment({ id: id(0xc2), title: '지도 교수 면담', start_at: at('15:00', '2026-11-26'), end_at: at('16:00', '2026-11-26') });
const todos = [
  todo({ id: id(1), title: '장학금 서류', time: '14:00', memo: '학과 사무실에 내기' }),
  todo({ id: id(2), title: '도서관 책 반납', day: '2026-11-24', done: true }),
];
const noticeDates = [
  { document_id: 1, ordinal: 0, title: '국가장학금 2차 신청', day: '2026-11-26', time: '18:00', label: '신청 마감', kind: 'deadline' as const, saved: true },
  { document_id: 2, ordinal: 0, title: '겨울 계절학기 수강 신청', day: '2026-11-27', time: null, label: '신청', kind: 'event' as const, saved: true },
];

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const day = (page: Page, date: string) => page.locator(`[data-day="${date}"]`);
const panel = (page: Page, name: RegExp) => page.getByRole('region', { name });
const wide = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
// Controls smaller than `least` px either way, by name, read once they settle.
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
  await mockDesktop(page, { extensions: { planner: true }, calendarTodos: todos, noticeDates });
  await mockBackButton(page);
  await mockPlanner(page, { commitments: [exam, meeting] });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '캘린더', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('캘린더');
  await expect(page.getByRole('heading', { name: '2026년 11월' })).toBeVisible();
  await expect(day(page, '2026-11-26').locator('.calendar-dot')).toHaveCount(3);
}

test('the month is a grid of day numbers and dots above the chosen day\'s list', async ({ page }) => {
  await open(page);
  // A day shows dots, not lines of text: the first three entries in the order the desktop lists them, then how many more.
  const thursday = day(page, '2026-11-26');
  await expect(thursday.locator('.calendar-entry')).toHaveCount(0);
  expect(await thursday.locator('.calendar-dot').evaluateAll((dots) => dots.map((dot) => dot.className.match(/dot-(\w+)/)?.[1]))).toEqual(['exam', 'commitment', 'todo']);
  await expect(thursday.locator('.calendar-dots-more')).toHaveText('+1');
  // A todo done keeps its dot in the line's colour, a date found in a notice is hollow, a day without entries has none.
  await expect(day(page, '2026-11-24').locator('.calendar-dot.done')).toHaveCount(1);
  await expect(day(page, '2026-11-27').locator('.calendar-dot.dot-notice')).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await expect(day(page, '2026-11-25').locator('.calendar-dot')).toHaveCount(0);
  // The dots are for the eye; the day's name says what it holds.
  await expect(thursday).toHaveAccessibleName('11월 26일 목요일, 할 일 1개, 시험 1개, 약속 1개, 공지 날짜 1개');

  // Each day is a thumb's size, seven to a row within the phone.
  const sizes = await page.locator('.calendar-day').evaluateAll((cells) => cells.map((cell) => cell.getBoundingClientRect()));
  expect(sizes).toHaveLength(35);
  for (const box of sizes) {
    expect(box.width).toBeGreaterThanOrEqual(44);
    expect(box.height).toBeGreaterThanOrEqual(52);
  }
  await expect(thursday.locator('.day-number')).toHaveCSS('font-size', '15px');

  // The chosen day's list is under the grid.
  const grid = (await page.locator('.calendar-grid').boundingBox())!;
  const today = panel(page, /11월 24일 화요일/);
  expect(grid.y + grid.height).toBeLessThanOrEqual((await today.boundingBox())!.y);
  await thursday.click();
  const chosen = panel(page, /11월 26일 목요일/);
  await expect(chosen.getByRole('heading', { level: 2 })).toHaveCSS('font-size', '17px');
  const list = chosen.getByRole('list', { name: '11월 26일 일정', exact: true });
  await expect(list.locator('.event-title')).toHaveText([/자료구조$/, /지도 교수 면담$/, /국가장학금 2차 신청$/]);
  await expect(list.locator('.todo-title')).toHaveText(/장학금 서류$/);
  await expect(list.locator('.event-title').first()).toHaveCSS('font-size', '15px');
  await expect(list.locator('.event-meta').first()).toHaveCSS('font-size', '13px');
  await expect(list.locator('.todo-title')).toHaveCSS('font-size', '16px');
  expect(await small(page, '.calendar-list .event')).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

test('the month\'s and the day\'s controls are large enough to tap', async ({ page }) => {
  await open(page);
  expect(await small(page, '.calendar-nav button, .calendar-toggle, .day-actions .button')).toEqual([]);
  await expect(page.locator('.calendar-toggle')).toHaveCSS('font-size', '15px');
  // The day's actions share the row under its heading.
  const actions = await page.locator('.day-actions .button').evaluateAll((buttons) => buttons.map((button) => button.getBoundingClientRect()));
  expect(actions.map((box) => box.y)).toEqual([actions[0].y, actions[0].y]);
  expect(actions[1].x + actions[1].width - actions[0].x).toBeGreaterThan(page.viewportSize()!.width - 40);

  // ‹ and › move by a month, 오늘 comes back.
  await page.getByRole('button', { name: '다음 달', exact: true }).click();
  await expect(page.getByRole('heading', { name: '2026년 12월' })).toBeVisible();
  await page.getByRole('button', { name: '오늘로 이동', exact: true }).click();
  await expect(page.getByRole('heading', { name: '2026년 11월' })).toBeVisible();
  await expect(day(page, '2026-11-24')).toBeFocused();

  // A todo's check and buttons: the check a 44 px target, the buttons on a line under its title.
  await day(page, '2026-11-26').click();
  const row = page.locator('.calendar-list .todo');
  expect(await small(page, '.calendar-list .todo-check, .calendar-list .todo-buttons .text-button')).toEqual([]);
  const titleBox = (await row.locator('.todo-title').boundingBox())!;
  for (const box of await row.locator('.todo-buttons .text-button').evaluateAll((buttons) => buttons.map((button) => button.getBoundingClientRect()))) {
    expect(box.y).toBeGreaterThanOrEqual(titleBox.y + titleBox.height);
  }
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

test('a todo reminder\'s note says the phone hands it to Android ahead, so it comes with the app closed', async ({ page }) => {
  await open(page);
  await day(page, '2026-11-25').click();
  const chosen = panel(page, /11월 25일 수요일/);
  await chosen.getByRole('button', { name: '할 일 추가', exact: true }).click();
  await chosen.getByRole('textbox', { name: '제목', exact: true }).fill('보고서 제출');
  await chosen.getByRole('combobox', { name: '시', exact: true }).selectOption('9');
  await chosen.getByRole('combobox', { name: '알림', exact: true }).selectOption('10분 전');
  // The desktop sends it while Rhythm runs; the phone schedules it with the OS (DECISIONS D59, B31).
  await expect(chosen.locator('.todo-reminder-note')).toHaveText('알림·백그라운드에서 알림을 켜 두면 휴대폰에 미리 예약해 앱이 닫혀 있어도 보냅니다. 7일보다 먼 알림은 7일 안으로 들어온 뒤 앱이 열려 있을 때 예약합니다.');
  await expect(chosen).not.toContainText('Rhythm이 열려 있고');
});

test('a todo is added, finished and changed with thumb-sized fields', async ({ page }) => {
  await open(page);
  await day(page, '2026-11-25').click();
  const chosen = panel(page, /11월 25일 수요일/);
  await expect(chosen).toContainText('일정 없음');
  await chosen.getByRole('button', { name: '할 일 추가', exact: true }).click();
  const title = chosen.getByRole('textbox', { name: '제목', exact: true });
  await expect(title).toHaveCSS('font-size', '16px');
  expect(await small(page, '.todo-form :is(input:not([type=checkbox]), select, textarea), .todo-actions .button')).toEqual([]);
  // 취소 and 추가 share the last row.
  const [cancel, add] = [chosen.getByRole('button', { name: '취소', exact: true }), chosen.getByRole('button', { name: '추가', exact: true })];
  const [cancelBox, addBox] = [(await cancel.boundingBox())!, (await add.boundingBox())!];
  expect(cancelBox.y).toBe(addBox.y);
  expect(addBox.x).toBeGreaterThan(cancelBox.x);
  expect(await wide(page)).toBeLessThanOrEqual(0);

  await title.fill('보고서 제출');
  await chosen.getByRole('combobox', { name: '시', exact: true }).selectOption('9');
  await add.click();
  await expect(chosen.getByRole('status')).toHaveText('할 일을 추가했습니다.');
  const list = chosen.getByRole('list', { name: '11월 25일 일정', exact: true });
  await expect(list.locator('.todo-title')).toHaveText('오전 9:00 보고서 제출');
  await expect(day(page, '2026-11-25').locator('.calendar-dot.dot-todo')).toHaveCount(1);

  await list.getByRole('checkbox', { name: '완료 표시' }).check();
  await expect(list.getByRole('checkbox', { name: '완료함' })).toBeChecked();
  await expect(day(page, '2026-11-25').locator('.calendar-dot.done')).toHaveCount(1);

  await list.getByRole('button', { name: '보고서 제출 수정', exact: true }).click();
  await expect(chosen.getByLabel('날짜')).toHaveCSS('font-size', '16px');
  expect(await small(page, '.todo-form :is(input:not([type=checkbox]), select, textarea), .todo-actions .button')).toEqual([]);
  await chosen.getByLabel('날짜').fill('2026-11-27');
  await chosen.getByRole('button', { name: '저장', exact: true }).click();
  await expect(panel(page, /11월 27일 금요일/).getByRole('list').locator('.todo-title')).toHaveText('오전 9:00 보고서 제출');
});
